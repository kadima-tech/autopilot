//! Forwarding to the TypeScript API.
//!
//! Every request this server has no route for goes here unchanged: the body
//! streams both ways (so `/api/stream`'s server-sent events and git's smart
//! HTTP transfers pass through as they are produced), and a WebSocket upgrade
//! (`/api/worker`) is joined end to end. The API checks its own auth, against
//! the same configuration this server read.

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hyper_util::rt::TokioIo;

use crate::http::error;
use crate::state::AppState;

/// Headers that describe one hop, not the request (RFC 9110 §7.6.1).
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
];

/// Every response says which side answered it: `rust` for a route this server
/// owns, `typescript` for one it forwarded. On a deployed control plane that is
/// how a broken port is told from a broken fallback.
pub const SERVED_BY: &str = "x-autopilot-served-by";

fn served_by(mut response: Response, side: &'static str) -> Response {
    response.headers_mut().insert(SERVED_BY, http::HeaderValue::from_static(side));
    response
}

/// Marks the responses of the routes this server owns.
pub async fn served_by_rust(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    if response.headers().contains_key(SERVED_BY) {
        return response;
    }
    served_by(response, "rust")
}

/// Requests carrying this header are answered by the TypeScript API even on
/// routes this server owns, when `AUTOPILOT_PARITY=1`, so a test can compare
/// the two answers to one request.
pub const PARITY_HEADER: &str = "x-autopilot-legacy";

fn strip_hop_by_hop(headers: &mut HeaderMap, keep_upgrade: bool) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .filter(|name| !(keep_upgrade && name == header::UPGRADE))
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        if !(keep_upgrade && name == "connection") {
            headers.remove(name);
        }
    }
    if !keep_upgrade {
        headers.remove(header::UPGRADE);
    }
}

fn is_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE)
        && headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.split(',').any(|token| token.trim().eq_ignore_ascii_case("upgrade")))
}

fn unavailable(err: impl std::fmt::Display) -> Response {
    eprintln!("[server] forwarding to the TypeScript API failed: {err}");
    error(StatusCode::BAD_GATEWAY, "the control plane is starting or restarting; try again in a moment")
}

/// A request this server has no route for: a built-in plugin's route goes to
/// the plugin host when this server hosts the plugins, anything else to the
/// TypeScript API.
pub async fn forward(State(state): State<AppState>, request: Request) -> Response {
    if let Some(host) = state.plugin_host.clone() {
        if let Some(base) = host.route_base(request.method().as_str(), request.uri().path()).await {
            return forward_to_plugins(&state, &base, request).await;
        }
    }
    forward_legacy(state, request).await
}

/// Send a request on to `base`, as it came, and stream the answer back.
async fn relay(state: &AppState, base: &str, request: Request, side: &'static str) -> Response {
    let (mut parts, body) = request.into_parts();
    let path = parts.uri.path_and_query().map_or("/", |pq| pq.as_str());
    parts.uri = match format!("{base}{path}").parse() {
        Ok(uri) => uri,
        Err(err) => return error(StatusCode::BAD_REQUEST, &format!("bad request target: {err}")),
    };
    strip_hop_by_hop(&mut parts.headers, false);
    parts.headers.remove(PARITY_HEADER);
    match state.legacy.client.request(http::Request::from_parts(parts, body)).await {
        Ok(response) => {
            let (mut parts, body) = response.into_parts();
            strip_hop_by_hop(&mut parts.headers, false);
            served_by(Response::from_parts(parts, Body::new(body)), side)
        }
        Err(err) => unavailable(err),
    }
}

/// What a forward answers with no TypeScript API (`AUTOPILOT_LEGACY=off`):
/// 501 naming the route, logged, so what still needs it can be listed.
fn not_ported(method: &http::Method, path: &str) -> Response {
    eprintln!("[server] 501 {method} {path}: forwarded to the TypeScript API, which is off (AUTOPILOT_LEGACY=off)");
    let message = format!("{method} {path} is served by the TypeScript API, which this control plane does not run (AUTOPILOT_LEGACY=off)");
    served_by(error(StatusCode::NOT_IMPLEMENTED, &message), "rust")
}

async fn forward_legacy(state: AppState, request: Request) -> Response {
    if state.legacy.is_off() {
        return not_ported(request.method(), request.uri().path());
    }
    if is_upgrade(request.headers()) {
        return forward_upgrade(state, request).await;
    }
    let base = state.legacy.base_url.clone();
    relay(&state, &base, request, "typescript").await
}

/// The plugin host checks no credentials, so the caller is checked here as
/// for this server's own routes, with the same CORS headers.
async fn forward_to_plugins(state: &AppState, base: &str, request: Request) -> Response {
    if let Some(refusal) = crate::auth::operator_refusal(&request, &state.config.auth) {
        return refusal;
    }
    let origin = request.headers().get(header::ORIGIN).cloned();
    let response = relay(state, base, request, "plugins").await;
    allow_origin(response, origin, state)
}

/// A request of this server's own to the TypeScript API, carrying the caller's
/// headers so it passes the same auth: its status and body, or the 502 a
/// failed forward answers.
pub async fn ask(state: &AppState, headers: &HeaderMap, method: http::Method, path: &str) -> Result<(StatusCode, Bytes), Box<Response>> {
    if state.legacy.is_off() {
        return Err(Box::new(not_ported(&method, path)));
    }
    let uri: http::Uri =
        format!("{}{path}", state.legacy.base_url).parse().map_err(|err| Box::new(error(StatusCode::BAD_REQUEST, &format!("bad request target: {err}"))))?;
    let mut headers = headers.clone();
    strip_hop_by_hop(&mut headers, false);
    for name in [header::CONTENT_LENGTH, header::CONTENT_TYPE] {
        headers.remove(name);
    }
    headers.remove(PARITY_HEADER);
    let mut request = http::Request::new(Body::empty());
    *request.method_mut() = method;
    *request.uri_mut() = uri;
    *request.headers_mut() = headers;
    let response = state.legacy.client.request(request).await.map_err(|err| Box::new(unavailable(err)))?;
    let status = response.status();
    let body = http_body_util::BodyExt::collect(response.into_body()).await.map_err(|err| Box::new(unavailable(err)))?.to_bytes();
    Ok((status, body))
}

/// A WebSocket (or any HTTP/1.1 upgrade): send the handshake on a fresh
/// connection and, once both sides have switched, copy bytes both ways until
/// either closes.
async fn forward_upgrade(state: AppState, mut request: Request) -> Response {
    let client_upgrade = hyper::upgrade::on(&mut request);
    let stream = match tokio::net::TcpStream::connect(&state.legacy.authority).await {
        Ok(stream) => stream,
        Err(err) => return unavailable(err),
    };
    let (mut sender, connection) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
        Ok(pair) => pair,
        Err(err) => return unavailable(err),
    };
    tokio::spawn(async move {
        if let Err(err) = connection.with_upgrades().await {
            eprintln!("[server] upgraded connection to the TypeScript API ended: {err}");
        }
    });

    let (mut parts, _) = request.into_parts();
    strip_hop_by_hop(&mut parts.headers, true);
    parts.headers.remove(PARITY_HEADER);
    let path = parts.uri.path_and_query().map_or("/", |pq| pq.as_str()).to_string();
    parts.uri = match path.parse() {
        Ok(uri) => uri,
        Err(err) => return error(StatusCode::BAD_REQUEST, &format!("bad request target: {err}")),
    };
    let mut response = match sender.send_request(http::Request::from_parts(parts, Body::empty())).await {
        Ok(response) => response,
        Err(err) => return unavailable(err),
    };
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        let (parts, body) = response.into_parts();
        return served_by(Response::from_parts(parts, Body::new(body)), "typescript");
    }
    let backend_upgrade = hyper::upgrade::on(&mut response);
    tokio::spawn(async move {
        match tokio::try_join!(client_upgrade, backend_upgrade) {
            Ok((client, backend)) => {
                let mut client = TokioIo::new(client);
                let mut backend = TokioIo::new(backend);
                let _ = tokio::io::copy_bidirectional(&mut client, &mut backend).await;
            }
            Err(err) => eprintln!("[server] upgrading a forwarded connection failed: {err}"),
        }
    });
    let (parts, _) = response.into_parts();
    served_by(Response::from_parts(parts, Body::empty()), "typescript")
}

/// With `AUTOPILOT_PARITY=1`, a request carrying [`PARITY_HEADER`] skips this
/// server's routes.
pub async fn parity(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if state.config.parity && request.headers().contains_key(PARITY_HEADER) {
        return forward_legacy(state, request).await;
    }
    next.run(request).await
}

/// CORS for the routes this server answers, as `@fastify/cors` did: with auth
/// off any origin is reflected, with auth on none is. Preflights are answered
/// by the TypeScript API, which receives every method this server has no
/// handler for.
pub async fn cors(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let origin = request.headers().get(header::ORIGIN).cloned();
    let response = next.run(request).await.into_response();
    allow_origin(response, origin, &state)
}

fn allow_origin(mut response: Response, origin: Option<http::HeaderValue>, state: &AppState) -> Response {
    if let (Some(origin), None) = (origin, &state.config.auth.api_token) {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.append(header::VARY, header::ORIGIN.as_str().parse().expect("static header"));
        headers.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, "x-idempotency-key".parse().expect("static header"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn hop_by_hop_headers_are_dropped_and_end_to_end_ones_kept() {
        let mut headers = map(&[
            ("connection", "keep-alive, x-private"),
            ("x-private", "1"),
            ("keep-alive", "timeout=5"),
            ("transfer-encoding", "chunked"),
            ("authorization", "Bearer t"),
            ("last-event-id", "7"),
        ]);
        strip_hop_by_hop(&mut headers, false);
        let mut names: Vec<&str> = headers.keys().map(HeaderName::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["authorization", "last-event-id"]);
    }

    #[test]
    fn an_upgrade_keeps_what_the_handshake_needs() {
        let mut headers = map(&[
            ("connection", "Upgrade"),
            ("upgrade", "websocket"),
            ("sec-websocket-key", "abc"),
            ("keep-alive", "1"),
        ]);
        assert!(is_upgrade(&headers));
        strip_hop_by_hop(&mut headers, true);
        assert_eq!(headers.get("upgrade").unwrap(), "websocket");
        assert_eq!(headers.get("connection").unwrap(), "Upgrade");
        assert!(headers.get("keep-alive").is_none());
        assert!(!is_upgrade(&map(&[("upgrade", "websocket")])));
    }
}
