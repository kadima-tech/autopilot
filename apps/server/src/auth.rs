//! Operator authentication. Port of `apps/api/src/domain/auth.ts`.
//!
//! With no `AUTOPILOT_API_TOKEN` the control plane is open and must bind to
//! loopback. With one, every `/api` route outside the public list needs the
//! token as a bearer or the session cookie derived from it.

use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use autopilot_contracts::profiles::{DEFAULT_PROFILE_ID, PROFILE_HEADER};
use axum::Router;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::http::{json_response, JsonBody};
use crate::state::AppState;

pub const SESSION_COOKIE: &str = "autopilot_session";
const SESSION_MAX_AGE_S: u64 = 30 * 24 * 60 * 60;
pub const AUTH_REQUIRED_HEADER: &str = "x-autopilot-auth";

#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    /// Operator token for the native app and API clients. `None` disables auth.
    pub api_token: Option<String>,
    /// Shared enrollment secret a runtime presents in its hello. Defaults to the API token.
    pub worker_token: Option<String>,
}

/// `NAME_FILE`'s contents, else `NAME`: an operator secret kept out of the database.
pub fn secret(read: &impl Fn(&str) -> Option<String>, name: &str) -> anyhow::Result<Option<String>> {
    if let Some(file) = read(&format!("{name}_FILE")).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        let value = std::fs::read_to_string(&file)
            .map_err(|err| anyhow::anyhow!("{name}_FILE ({file}) could not be read: {err}"))?
            .trim()
            .to_string();
        if value.is_empty() {
            anyhow::bail!("{name}_FILE ({file}) is empty");
        }
        return Ok(Some(value));
    }
    Ok(read(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
}

impl AuthConfig {
    pub fn from_env() -> anyhow::Result<AuthConfig> {
        AuthConfig::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(read: impl Fn(&str) -> Option<String>) -> anyhow::Result<AuthConfig> {
        let api_token = secret(&read, "AUTOPILOT_API_TOKEN")?;
        let worker_token = secret(&read, "AUTOPILOT_WORKER_TOKEN")?.or_else(|| api_token.clone());
        for (name, value) in [("AUTOPILOT_API_TOKEN", &api_token), ("AUTOPILOT_WORKER_TOKEN", &worker_token)] {
            if value.as_ref().is_some_and(|v| v.chars().count() < 24) {
                anyhow::bail!("{name} must be at least 24 characters");
            }
        }
        Ok(AuthConfig { api_token, worker_token })
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let lowered = host.trim().to_lowercase();
    let h = lowered.trim_start_matches('[').trim_end_matches(']');
    if h == "localhost" || h == "::1" {
        return true;
    }
    let parts: Vec<&str> = h.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts[1..].iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Fail closed: a control plane reachable from the network must have a token.
pub fn assert_safe_bind(host: &str, config: &AuthConfig) -> anyhow::Result<()> {
    if is_loopback_host(host) || config.api_token.is_some() {
        return Ok(());
    }
    anyhow::bail!(
        "Refusing to listen on {host} without authentication. Set AUTOPILOT_API_TOKEN (or AUTOPILOT_API_TOKEN_FILE), or bind to 127.0.0.1."
    )
}

/// A fresh 256-bit secret, URL-safe, for a link between this server and a process it starts.
pub fn random_secret() -> String {
    let mut secret = [0u8; 32];
    getrandom::getrandom(&mut secret).expect("the OS random source is available");
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, secret)
}

/// Constant time for equal lengths, like `crypto.timingSafeEqual`.
pub fn safe_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether a worker's hello token is accepted: the shared enrollment secret
/// when auth is on, otherwise the runtime row's own token.
pub fn worker_authorized(config: &AuthConfig, presented: &str, stored_token: Option<&str>) -> bool {
    if config.api_token.is_some() {
        return config.worker_token.as_deref().is_some_and(|token| safe_equal(presented, token));
    }
    stored_token.is_some_and(|token| safe_equal(presented, token))
}

/// Rotating the API token invalidates every session derived from it.
pub fn session_value(api_token: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(api_token.as_bytes()).expect("HMAC takes any key length");
    mac.update(b"autopilot-session-v1");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// `decodeURIComponent`, or `None` where JavaScript would throw.
pub fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = value.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn read_cookie(header: Option<&str>, name: &str) -> Option<String> {
    for part in header?.split(';') {
        let Some(eq) = part.find('=') else { continue };
        if part[..eq].trim() == name {
            return decode_uri_component(part[eq + 1..].trim());
        }
    }
    None
}

fn bearer(value: Option<&str>) -> Option<&str> {
    value?.strip_prefix("Bearer ").map(str::trim)
}

/// Routes that stay reachable without the operator token. The agent tool,
/// planning tool, voice tool, MCP and git (lease token) endpoints carry their
/// own scoped bearer tokens.
pub fn is_public_route(method: &Method, uri: &str) -> bool {
    let pathname = uri.split('?').next().unwrap_or("");
    if !pathname.starts_with("/api/") && pathname != "/api" {
        return true;
    }
    pathname == "/api/health"
        || pathname.starts_with("/api/auth/")
        || pathname == "/api/agent/tools"
        || pathname.starts_with("/api/agent/tools/")
        || (pathname == "/api/planning/tools" && method == Method::POST)
        || (pathname.starts_with("/api/voice/tools/") && method == Method::POST)
        // The broker mint carries its own lease-bound capability, checked on every call.
        || (pathname == "/api/broker/mint" && method == Method::POST)
        || pathname == "/api/mcp"
        // The browser returning from an MCP server's OAuth sign-in; its single-use state is the proof.
        || (pathname == "/api/mcp-oauth/callback" && method == Method::GET)
        || pathname.starts_with("/api/git/")
        // Forge CI hooks sign the body. They do not carry the operator token.
        || (pathname == "/api/hooks/ci" && method == Method::POST)
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The `host` of a URL the way WHATWG `URL` reports it: lowercased, default port dropped.
fn origin_host(origin: &str) -> Option<String> {
    let (scheme, rest) = origin.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host).to_ascii_lowercase();
    if authority.is_empty() {
        return None;
    }
    let default_port = match scheme.as_str() {
        "http" | "ws" => Some("80"),
        "https" | "wss" => Some("443"),
        _ => None,
    };
    // The port is what follows the last `:` outside an IPv6 literal's brackets.
    let port_at = authority.rfind(':').filter(|&at| !authority[at..].contains(']'));
    Some(match port_at {
        Some(at) if authority[at + 1..].is_empty() || Some(&authority[at + 1..]) == default_port => {
            authority[..at].to_string()
        }
        _ => authority,
    })
}

/// Cookie-authenticated writes must come from this origin, since cookies ride along cross-site.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = header_str(headers, "origin") else { return true };
    let host = header_str(headers, "x-forwarded-host").or_else(|| header_str(headers, "host"));
    origin_host(origin).is_some_and(|found| Some(found.as_str()) == host)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthDecision {
    Public,
    Bearer,
    Session,
    Denied,
    Forbidden,
}

pub fn authorize(method: &Method, uri: &str, headers: &HeaderMap, config: &AuthConfig) -> AuthDecision {
    let Some(api_token) = config.api_token.as_deref() else { return AuthDecision::Public };
    if is_public_route(method, uri) {
        return AuthDecision::Public;
    }
    if let Some(token) = bearer(header_str(headers, "authorization")) {
        return if safe_equal(token, api_token) { AuthDecision::Bearer } else { AuthDecision::Denied };
    }
    if let Some(cookie) = read_cookie(header_str(headers, "cookie"), SESSION_COOKIE) {
        if safe_equal(&cookie, &session_value(api_token)) {
            let safe_method = method == Method::GET || method == Method::HEAD || method == Method::OPTIONS;
            return if safe_method || same_origin(headers) { AuthDecision::Session } else { AuthDecision::Forbidden };
        }
    }
    AuthDecision::Denied
}

fn is_https(headers: &HeaderMap) -> bool {
    header_str(headers, "x-forwarded-proto")
        .and_then(|value| value.split(',').next())
        .is_some_and(|proto| proto.trim() == "https")
}

fn session_cookie(headers: &HeaderMap, value: &str, max_age: u64) -> String {
    let mut parts = vec![
        format!("{SESSION_COOKIE}={}", encode_uri_component(value)),
        "Path=/".to_string(),
        "HttpOnly".to_string(),
        "SameSite=Lax".to_string(),
        format!("Max-Age={max_age}"),
    ];
    if is_https(headers) {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

/// `encodeURIComponent`.
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The answer to a request the operator check refuses, or `None` when it may go on.
pub fn operator_refusal(request: &Request, config: &AuthConfig) -> Option<Response> {
    refusal(request_decision(request, config))
}

/// What `authorize` decides for a request.
pub fn request_decision(request: &Request, config: &AuthConfig) -> AuthDecision {
    let uri = request.uri().path_and_query().map_or_else(|| request.uri().path().to_string(), |pq| pq.to_string());
    authorize(request.method(), &uri, request.headers(), config)
}

/// The answer to a request the decision does not let through.
fn refusal(decision: AuthDecision) -> Option<Response> {
    match decision {
        AuthDecision::Denied => {
            let mut response =
                json_response(StatusCode::UNAUTHORIZED, &json!({ "ok": false, "error": "authentication required" }));
            let headers = response.headers_mut();
            headers.insert(AUTH_REQUIRED_HEADER, "required".parse().expect("static header"));
            headers.insert(header::CACHE_CONTROL, "no-store".parse().expect("static header"));
            Some(response)
        }
        AuthDecision::Forbidden => {
            Some(json_response(StatusCode::FORBIDDEN, &json!({ "ok": false, "error": "cross-origin request refused" })))
        }
        _ => None,
    }
}

/// The profile a request acts as (`autopilot_contracts::profiles`). Handlers
/// behind [`require_operator`] read it as an `Extension<ActingProfile>`; a
/// request relayed to the plugin host carries it as [`PROFILE_HEADER`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActingProfile(pub String);

/// The profile a decision acts as, or `None` when the request is not let
/// through. The operator token and its session are the default profile's; a
/// route with its own scoped token (an agent tool, MCP, git) acts as the
/// default profile too until its token names one.
pub fn acting_profile(decision: AuthDecision) -> Option<ActingProfile> {
    match decision {
        AuthDecision::Denied | AuthDecision::Forbidden => None,
        AuthDecision::Public | AuthDecision::Bearer | AuthDecision::Session => {
            Some(ActingProfile(DEFAULT_PROFILE_ID.to_string()))
        }
    }
}

/// Check a request and, when it is let through, record the profile it acts
/// as: the `ActingProfile` extension and [`PROFILE_HEADER`], replacing any
/// value the caller sent, so nothing downstream trusts a client's claim.
/// Answers the refusal when it is not let through.
pub fn admit(request: &mut Request, config: &AuthConfig) -> Option<Response> {
    let decision = request_decision(request, config);
    if let Some(refused) = refusal(decision) {
        return Some(refused);
    }
    request.headers_mut().remove(PROFILE_HEADER);
    if let Some(profile) = acting_profile(decision) {
        if let Ok(value) = profile.0.parse() {
            request.headers_mut().insert(PROFILE_HEADER, value);
        }
        request.extensions_mut().insert(profile);
    }
    None
}

/// The check every route this server owns runs before its handler.
pub async fn require_operator(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    match admit(&mut request, &state.config.auth) {
        Some(refusal) => refusal,
        None => next.run(request).await,
    }
}

async fn session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let config = &state.config.auth;
    let decision = authorize(&Method::GET, "/api/snapshot", &headers, config);
    let profile_id = acting_profile(decision).map(|ActingProfile(id)| id);
    json_response(
        StatusCode::OK,
        &json!({
            "required": config.api_token.is_some(),
            "authenticated": decision != AuthDecision::Denied,
            "profileId": profile_id,
        }),
    )
}

async fn login(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    let Some(api_token) = state.config.auth.api_token.as_deref() else {
        return json_response(StatusCode::OK, &json!({ "ok": true, "required": false }));
    };
    let token = body.get("token").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if !same_origin(&headers) || token.is_empty() || !safe_equal(token, api_token) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        return json_response(StatusCode::UNAUTHORIZED, &json!({ "ok": false, "error": "invalid token" }));
    }
    let cookie = session_cookie(&headers, &session_value(api_token), SESSION_MAX_AGE_S);
    ([(header::SET_COOKIE, cookie)], json_response(StatusCode::OK, &json!({ "ok": true }))).into_response()
}

async fn logout(headers: HeaderMap) -> Response {
    let cookie = session_cookie(&headers, "", 0);
    ([(header::SET_COOKIE, cookie)], json_response(StatusCode::OK, &json!({ "ok": true }))).into_response()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/session", get(session))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "a-very-long-operator-token-0123";

    fn config() -> AuthConfig {
        AuthConfig { api_token: Some(TOKEN.into()), worker_token: Some(TOKEN.into()) }
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(http::HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap());
        }
        map
    }

    #[test]
    fn tokens_must_be_long_enough() {
        let short = AuthConfig::from_lookup(|name| (name == "AUTOPILOT_API_TOKEN").then(|| "short".into()));
        assert_eq!(short.unwrap_err().to_string(), "AUTOPILOT_API_TOKEN must be at least 24 characters");
        let ok = AuthConfig::from_lookup(|name| (name == "AUTOPILOT_API_TOKEN").then(|| format!(" {TOKEN} "))).unwrap();
        assert_eq!(ok.api_token.as_deref(), Some(TOKEN));
        assert_eq!(ok.worker_token.as_deref(), Some(TOKEN), "the worker secret defaults to the API token");
    }

    #[test]
    fn loopback_hosts() {
        for host in ["localhost", "127.0.0.1", "127.1.2.3", "::1", "[::1]", " LOCALHOST "] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["0.0.0.0", "192.168.1.2", "127.0.0", "127.0.0.1234", "example.com"] {
            assert!(!is_loopback_host(host), "{host}");
        }
        assert!(assert_safe_bind("0.0.0.0", &AuthConfig::default()).is_err());
        assert!(assert_safe_bind("0.0.0.0", &config()).is_ok());
    }

    #[test]
    fn the_session_value_matches_the_typescript_derivation() {
        // createHmac("sha256", TOKEN).update("autopilot-session-v1").digest("base64url")
        assert_eq!(session_value(TOKEN), "VM1mFJfIhSyeGbO4aH1bk4j9Q1XweDoXQ7SJ9wjU784");
    }

    #[test]
    fn decisions() {
        let c = config();
        let get = Method::GET;
        assert_eq!(authorize(&get, "/api/snapshot", &headers(&[]), &AuthConfig::default()), AuthDecision::Public);
        assert_eq!(authorize(&get, "/api/health", &headers(&[]), &c), AuthDecision::Public);
        assert_eq!(authorize(&get, "/api/snapshot", &headers(&[]), &c), AuthDecision::Denied);
        let bearer = format!("Bearer {TOKEN}");
        assert_eq!(authorize(&get, "/api/snapshot", &headers(&[("authorization", &bearer)]), &c), AuthDecision::Bearer);
        assert_eq!(
            authorize(&get, "/api/snapshot", &headers(&[("authorization", "Bearer nope")]), &c),
            AuthDecision::Denied
        );
        let cookie = format!("other=1; {SESSION_COOKIE}={}", session_value(TOKEN));
        assert_eq!(authorize(&get, "/api/snapshot", &headers(&[("cookie", &cookie)]), &c), AuthDecision::Session);
        let post = Method::POST;
        let cross = headers(&[("cookie", &cookie), ("origin", "https://evil.example"), ("host", "127.0.0.1:3001")]);
        assert_eq!(authorize(&post, "/api/commands", &cross, &c), AuthDecision::Forbidden);
        let same = headers(&[("cookie", &cookie), ("origin", "http://127.0.0.1:3001"), ("host", "127.0.0.1:3001")]);
        assert_eq!(authorize(&post, "/api/commands", &same, &c), AuthDecision::Session);
        assert_eq!(authorize(&post, "/api/planning/tools", &headers(&[]), &c), AuthDecision::Public);
        assert_eq!(authorize(&post, "/api/hooks/ci", &headers(&[]), &c), AuthDecision::Public);
        assert_eq!(authorize(&get, "/api/hooks/ci", &headers(&[]), &c), AuthDecision::Denied);
        assert_eq!(authorize(&get, "/api/planning/tools", &headers(&[]), &c), AuthDecision::Denied);
    }

    #[test]
    fn every_request_let_through_acts_as_the_default_profile() {
        let default = Some(ActingProfile(DEFAULT_PROFILE_ID.to_string()));
        for decision in [AuthDecision::Public, AuthDecision::Bearer, AuthDecision::Session] {
            assert_eq!(acting_profile(decision), default, "{decision:?}");
        }
        assert_eq!(acting_profile(AuthDecision::Denied), None);
        assert_eq!(acting_profile(AuthDecision::Forbidden), None);
    }

    #[test]
    fn an_admitted_request_carries_its_profile_and_never_the_callers_claim() {
        let c = config();
        let request = |auth: Option<&str>| {
            let mut builder = http::Request::get("/api/projects").header(PROFILE_HEADER, "profile_someone_else");
            if let Some(auth) = auth {
                builder = builder.header("authorization", auth);
            }
            builder.body(axum::body::Body::empty()).unwrap()
        };
        let mut admitted = request(Some(&format!("Bearer {TOKEN}")));
        assert!(admit(&mut admitted, &c).is_none());
        assert_eq!(admitted.headers().get(PROFILE_HEADER).unwrap(), DEFAULT_PROFILE_ID);
        assert_eq!(admitted.extensions().get::<ActingProfile>(), Some(&ActingProfile(DEFAULT_PROFILE_ID.into())));

        let mut refused = request(None);
        let answer = admit(&mut refused, &c).expect("refused");
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
        assert!(refused.extensions().get::<ActingProfile>().is_none());
    }

    #[test]
    fn origin_hosts_follow_the_url_standard() {
        assert_eq!(origin_host("http://Example.com:80").as_deref(), Some("example.com"));
        assert_eq!(origin_host("https://example.com:443/x").as_deref(), Some("example.com"));
        assert_eq!(origin_host("http://127.0.0.1:3001").as_deref(), Some("127.0.0.1:3001"));
        assert_eq!(origin_host("http://[::1]:80").as_deref(), Some("[::1]"));
        assert_eq!(origin_host("http://[::1]").as_deref(), Some("[::1]"));
        assert_eq!(origin_host("http://host:").as_deref(), Some("host"));
        assert_eq!(origin_host("http://u:p@h:81").as_deref(), Some("h:81"));
        assert_eq!(origin_host("null"), None);
    }

    #[test]
    fn cookies_decode_like_javascript() {
        assert_eq!(read_cookie(Some("a=1; b=x%20y"), "b").as_deref(), Some("x y"));
        assert_eq!(read_cookie(Some("b=%zz"), "b"), None);
        assert_eq!(read_cookie(None, "b"), None);
        assert_eq!(encode_uri_component("a b/c"), "a%20b%2Fc");
    }
}
