//! `POST /api/hooks/ci`: the CI plugin's signed webhook (GitHub `workflow_run`
//! and `check_suite`, a GitLab pipeline hook). Public: the signature is the
//! check. Served while the CI plugin is enabled; otherwise no route takes it.

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use serde_json::json;

use crate::http::{json_response, route_not_found};
use crate::plugins::ci_responder::{accept_hook, publish_hook, CI_PLUGIN_ID};
use crate::plugins::native::plugin_enabled;
use crate::state::AppState;

async fn hook(State(state): State<AppState>, request: Request) -> Response {
    if !plugin_enabled(&state.db, CI_PLUGIN_ID).await.unwrap_or(false) {
        return route_not_found(&request);
    }
    let headers: HeaderMap = request.headers().clone();
    let Ok(body) = axum::body::to_bytes(request.into_body(), 25 * 1024 * 1024).await else {
        return json_response(StatusCode::PAYLOAD_TOO_LARGE, &json!({ "ok": false, "error": "The hook body is too large." }));
    };
    respond(&state, &headers, &body).await
}

async fn respond(state: &AppState, headers: &HeaderMap, body: &Bytes) -> Response {
    let secret = std::env::var("CI_RESPONDER_WEBHOOK_SECRET").ok();
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
    match accept_hook(secret.as_deref(), header, body) {
        Err((status, error)) => json_response(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), &json!({ "ok": false, "error": error })),
        Ok(notice) => {
            let reach = state.plugin_host.reach();
            if let Err(error) = publish_hook(&reach, notice).await {
                eprintln!("[plugin {CI_PLUGIN_ID}] the hook was not published: {error:#}");
                return json_response(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "ok": false, "error": format!("{error:#}") }));
            }
            StatusCode::NO_CONTENT.into_response()
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/hooks/ci", post(hook))
}
