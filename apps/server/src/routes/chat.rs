//! `GET /api/chat/:surface/:id`: one page of a chat as a `ChatView` (port
//! of `apps/api/src/chat-routes.ts`). The workstream and design chats are
//! projected here (`domain/chat.rs`); a planning, breakout, canvas or
//! supervisor chat is forwarded to the TypeScript engine unchanged.

use std::collections::HashMap;

use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Map, Value};

use autopilot_contracts::chat::{ChatPageQuery, ChatSurface};

use crate::domain::chat;
use crate::http::{json_response, ok, ApiError};
use crate::proxy;
use crate::state::AppState;

/// This route's refusals carry only `{ error }`.
fn refused(status: StatusCode, message: &str) -> Response {
    json_response(status, &json!({ "error": message }))
}

async fn page(
    State(state): State<AppState>,
    Path((surface, id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Response {
    let Some(surface) = ChatSurface::from_wire(&surface) else { return refused(StatusCode::NOT_FOUND, "unknown chat surface") };
    if !chat::projects_here(surface) {
        return proxy::forward(State(state), request).await;
    }
    let query: Map<String, Value> = query.into_iter().map(|(key, value)| (key, Value::String(value))).collect();
    let query: ChatPageQuery = match autopilot_contracts::parse(&Value::Object(query)) {
        Ok(query) => query,
        Err(err) => return refused(StatusCode::BAD_REQUEST, err.message()),
    };
    match chat::view(&state.db, surface, &id, query.before, query.limit).await {
        Ok(Ok(view)) => ok(&view),
        Ok(Err(refusal)) => refused(refusal.status, &refusal.message),
        Err(err) => ApiError::from(err).into_response(),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/{surface}/{id}", get(page))
}
