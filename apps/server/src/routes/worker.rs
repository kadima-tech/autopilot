//! `/api/worker`, the workers' WebSocket. With `AUTOPILOT_WORKER_HUB=rust`
//! this server holds it (`domain/worker_hub.rs`); otherwise it is joined end
//! to end to the TypeScript hub, as every other upgrade is. Outside operator
//! auth: a worker proves itself in its `hello`.
//!
//! The TypeScript API's internal routes (`/api/internal/…`: the hub's link,
//! preparing a terminal's checkout) are reachable only on that API's loopback
//! port, never forwarded from this one.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{any, get};
use axum::Router;
use serde_json::json;

use crate::http::json_response;
use crate::proxy;
use crate::state::AppState;
use crate::ws;

async fn worker(State(state): State<AppState>, request: Request) -> Response {
    let Some(hub) = state.hub.clone().filter(|_| ws::is_websocket(request.headers())) else {
        return proxy::forward(State(state), request).await;
    };
    let (mut response, socket) = ws::accept(request);
    response.headers_mut().insert(proxy::SERVED_BY, http::HeaderValue::from_static("rust"));
    tokio::spawn(async move {
        if let Some(socket) = socket.await {
            hub.serve_worker(socket).await;
        }
    });
    response
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/worker", get(worker))
}

/// Answered as a route that does not exist.
async fn link(request: Request) -> Response {
    let message = format!("Route {}:{} not found", request.method(), request.uri().path());
    json_response(StatusCode::NOT_FOUND, &json!({ "message": message, "error": "Not Found", "statusCode": 404 }))
}

/// Under operator auth, like any route.
pub fn link_routes() -> Router<AppState> {
    Router::new().route("/api/internal/{*rest}", any(link))
}
