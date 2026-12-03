//! The user's viewer of a workstream's kept virtual desktop: its state,
//! opening (resuming) it, its screen as a PNG, input to it, and suspending it
//! (`domain/virtual_desktop.rs`). Answered here when this server holds the
//! workers' sockets (`AUTOPILOT_WORKER_HUB=rust`); with `typescript` the
//! TypeScript hub holds them and its routes answer.

use axum::extract::{FromRequest, Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Map, Value};

use crate::domain::virtual_desktop::{workstream_desktop, ViewerAnswer, ViewerRequest};
use crate::http::{json_response, ApiError, JsonBody};
use crate::proxy;
use crate::state::AppState;

async fn viewer(state: AppState, id: String, op: ViewerRequest, request: Request) -> Response {
    let Some(hub) = state.hub.clone() else { return proxy::forward(State(state), request).await };
    let body = match JsonBody::from_request(request, &state).await {
        Ok(JsonBody(Value::Object(body))) => body,
        Ok(_) => Map::new(),
        Err(rejection) => return rejection,
    };
    let answer = match workstream_desktop(&state.db, &hub, &id, op, &body).await {
        Ok(answer) => answer,
        Err(err) => return ApiError::from(err).into_response(),
    };
    match answer {
        ViewerAnswer::State { state, detail } => json_response(StatusCode::OK, &json!({ "state": state, "detail": detail })),
        ViewerAnswer::Refused { status, error } => {
            json_response(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &json!({ "error": error }))
        }
        ViewerAnswer::Frame(frame) => {
            let mut response = frame.into_response();
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            response
        }
    }
}

async fn state_of(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    viewer(state, id, ViewerRequest::State, request).await
}

async fn resume(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    viewer(state, id, ViewerRequest::Resume, request).await
}

async fn suspend(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    viewer(state, id, ViewerRequest::Suspend, request).await
}

async fn input(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    viewer(state, id, ViewerRequest::Input, request).await
}

async fn frame(State(state): State<AppState>, Path(id): Path<String>, request: Request) -> Response {
    viewer(state, id, ViewerRequest::Frame, request).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/workstreams/{id}/desktop", get(state_of))
        .route("/api/workstreams/{id}/desktop/resume", post(resume))
        .route("/api/workstreams/{id}/desktop/suspend", post(suspend))
        .route("/api/workstreams/{id}/desktop/input", post(input))
        .route("/api/workstreams/{id}/desktop/frame", get(frame))
}
