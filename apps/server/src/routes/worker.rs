//! `/api/worker`, the workers' WebSocket, held by the worker hub
//! (`domain/worker_hub.rs`). Outside operator auth: a worker proves itself in
//! its `hello`.

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use crate::proxy;
use crate::state::AppState;
use crate::ws;

async fn worker(State(state): State<AppState>, request: Request) -> Response {
    if !ws::is_websocket(request.headers()) {
        return proxy::unrouted(State(state), request).await;
    }
    let hub = state.hub.clone();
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
