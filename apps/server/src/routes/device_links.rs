use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use super::agent_tools::bearer;
use crate::http::error;
use crate::state::AppState;
use crate::ws;

async fn connect(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    if !ws::is_websocket(request.headers()) {
        return error(StatusCode::UPGRADE_REQUIRED, "Connect to a link with a WebSocket.");
    }
    if !state.hub.links.admit(&id, &bearer(request.headers()).unwrap_or_default()) {
        return error(StatusCode::UNAUTHORIZED, "This token does not give access to that link.");
    }
    let hub = state.hub.clone();
    let (response, socket) = ws::accept(request);
    tokio::spawn(async move {
        if let Some(socket) = socket.await {
            hub.links.connect(&id, socket);
        }
    });
    response
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/agent/tools/device-links/{id}", get(connect))
}
