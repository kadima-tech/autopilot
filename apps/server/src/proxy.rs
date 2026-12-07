//! What this server answers for a request no route of its own takes: a CORS
//! preflight, a built-in plugin's route (relayed to the plugin host, the body
//! streaming both ways), or the 404 Fastify answered.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;

use crate::http::{error, route_not_found};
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

/// Every response says who answered it: `rust` for this server's routes,
/// `plugins` for a built-in plugin's route the plugin host answered.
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

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    headers.remove(header::UPGRADE);
}

fn client() -> &'static Client<HttpConnector, Body> {
    static CLIENT: std::sync::LazyLock<Client<HttpConnector, Body>> = std::sync::LazyLock::new(|| Client::builder(TokioExecutor::new()).build_http());
    &CLIENT
}

/// A request no route takes: a preflight, a built-in plugin's route, or a 404
/// for a caller who passed auth.
pub async fn unrouted(State(state): State<AppState>, request: Request) -> Response {
    if request.method() == Method::OPTIONS {
        return served_by(preflight(&request, &state), "rust");
    }
    if let Some(base) = state.plugin_host.route_base(request.method().as_str(), request.uri().path()).await {
        return forward_to_plugins(&state, &base, request).await;
    }
    if let Some(refusal) = crate::auth::operator_refusal(&request, &state.config.auth) {
        return served_by(refusal, "rust");
    }
    served_by(route_not_found(&request), "rust")
}

/// `@fastify/cors`'s preflight with its defaults: with auth off any origin is
/// reflected with the headers it asks for; with auth on CORS is off and a
/// preflight finds no route.
fn preflight(request: &Request, state: &AppState) -> Response {
    if state.config.auth.api_token.is_some() {
        return route_not_found(request);
    }
    let headers = request.headers();
    let (Some(origin), true) = (headers.get(header::ORIGIN).cloned(), headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)) else {
        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "Invalid Preflight Request").into_response();
    };
    let mut response = (StatusCode::NO_CONTENT, [(header::CONTENT_LENGTH, "0")]).into_response();
    let out = response.headers_mut();
    out.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    out.append(header::VARY, header::ORIGIN.as_str().parse().expect("static header"));
    out.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, "x-idempotency-key".parse().expect("static header"));
    out.insert(header::ACCESS_CONTROL_ALLOW_METHODS, "GET,HEAD,POST".parse().expect("static header"));
    out.append(header::VARY, "Access-Control-Request-Headers".parse().expect("static header"));
    if let Some(asked) = headers.get(header::ACCESS_CONTROL_REQUEST_HEADERS).cloned() {
        out.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, asked);
    }
    response
}

/// The plugin host checks no credentials, so the caller is checked here as
/// for this server's own routes, with the same CORS headers, and the profile
/// it acts as rides along in `x-autopilot-profile` (`auth::admit`).
async fn forward_to_plugins(state: &AppState, base: &str, mut request: Request) -> Response {
    if let Some(refusal) = crate::auth::admit(&mut request, &state.config.auth) {
        return refusal;
    }
    let origin = request.headers().get(header::ORIGIN).cloned();
    let (mut parts, body) = request.into_parts();
    let path = parts.uri.path_and_query().map_or("/", |pq| pq.as_str());
    parts.uri = match format!("{base}{path}").parse() {
        Ok(uri) => uri,
        Err(err) => return error(StatusCode::BAD_REQUEST, &format!("bad request target: {err}")),
    };
    strip_hop_by_hop(&mut parts.headers);
    let response = match client().request(http::Request::from_parts(parts, body)).await {
        Ok(response) => {
            let (mut parts, body) = response.into_parts();
            strip_hop_by_hop(&mut parts.headers);
            served_by(Response::from_parts(parts, Body::new(body)), "plugins")
        }
        Err(err) => {
            eprintln!("[server] relaying to the plugin host failed: {err}");
            error(StatusCode::BAD_GATEWAY, "the plugin host is starting or restarting; try again in a moment")
        }
    };
    allow_origin(response, origin, state)
}

/// CORS for the routes this server answers, as `@fastify/cors` did: with auth
/// off any origin is reflected, with auth on none is.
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
        strip_hop_by_hop(&mut headers);
        let mut names: Vec<&str> = headers.keys().map(HeaderName::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["authorization", "last-event-id"]);
    }
}
