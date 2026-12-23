use autopilot_contracts::handoff::{read_package_keys, MAX_PACKAGE_BYTES, PACKAGE_DIGEST_HEADER, PACKAGE_KEYS_HEADER};
use axum::body::{to_bytes, Body};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use super::agent_tools::bearer;
use crate::domain::env_switch::{self, PackageRefusal};
use crate::http::{error, ok, ApiResult, JsonBody};
use crate::state::AppState;

const WRONG_TOKEN: &str = "This token does not give access to that switch's work.";

fn unauthorized() -> Response {
    error(StatusCode::UNAUTHORIZED, WRONG_TOKEN)
}

async fn hand_over(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_owned();
    let Some(token) = bearer(&headers) else { return Ok(unauthorized()) };
    let keys = match read_package_keys(&text(PACKAGE_KEYS_HEADER)) {
        Ok(keys) => keys,
        Err(problem) => return Ok(error(StatusCode::BAD_REQUEST, &problem)),
    };
    if !env_switch::asked_with(&state.db, &id, &token).await? {
        return Ok(unauthorized());
    }
    let Ok(body) = to_bytes(body, MAX_PACKAGE_BYTES).await else { return Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "The package is too large, or was cut short.")) };
    let (hub, digest) = (state.hub.clone(), text(PACKAGE_DIGEST_HEADER));
    // Its own task: the lease must not be left half moved when the worker hangs up.
    let moved = tokio::spawn(async move { env_switch::hand_over(&hub, &id, &token, keys, &digest, &body).await });
    Ok(match moved.await.map_err(anyhow::Error::from)?? {
        Ok(answer) => ok(&answer),
        Err(PackageRefusal::Unauthorized) => unauthorized(),
        Err(PackageRefusal::Damaged) => error(StatusCode::BAD_REQUEST, "The package does not match its digest."),
    })
}

async fn decline(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let token = bearer(&headers).unwrap_or_default();
    let reason = body["reason"].as_str().unwrap_or("its work could not be packed");
    Ok(match env_switch::decline(&state.hub, &id, &token, reason).await? {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => unauthorized(),
    })
}

async fn package(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let token = bearer(&headers).unwrap_or_default();
    Ok(match env_switch::package(&state.db, &state.config.data_dir, &id, &token).await? {
        Some(bytes) => ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response(),
        None => unauthorized(),
    })
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/worker/handoffs/{id}", get(package).put(hand_over).delete(decline))
}
