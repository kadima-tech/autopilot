//! What this server answers for a request no route of its own takes: a CORS
//! preflight, or the 404 Fastify answered.

use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::http::route_not_found;
use crate::state::AppState;

/// Every response says who answered it: `rust`, this server.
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

/// A request no route takes: a preflight, or a 404 for a caller who passed auth.
pub async fn unrouted(State(state): State<AppState>, request: Request) -> Response {
    if request.method() == Method::OPTIONS {
        return served_by(preflight(&request, &state), "rust");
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
