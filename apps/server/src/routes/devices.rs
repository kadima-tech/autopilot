use autopilot_contracts::devices::declared_fact;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::devices::{self, Declared};
use crate::http::{ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

async fn listed(state: &AppState) -> ApiResult {
    Ok(ok(&json!({ "ok": true, "devices": devices::list(&state.db).await? })))
}

async fn list(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "devices": devices::list(&state.db).await? })))
}

async fn declare(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let text = |key: &str| body.get(key).and_then(Value::as_str);
    let fact = declared_fact(text("key").unwrap_or_default(), text("value")).map_err(ApiError::bad_request)?;
    match devices::declare(&state.db, &id, &fact).await? {
        Declared::Done => listed(&state).await,
        Declared::UnknownDevice => Err(ApiError::not_found("Unknown device")),
        Declared::Measured(value) => {
            Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("Autopilot measures {} on this computer itself and found {value}, so there is nothing to declare.", fact.key),
            ))
        }
    }
}

async fn retract(State(state): State<AppState>, Path((id, key)): Path<(String, String)>) -> ApiResult {
    if !devices::retract(&state.db, &id, &key).await? {
        return Err(ApiError::not_found("Nobody declared that for this device"));
    }
    listed(&state).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/devices", get(list))
        .route("/api/devices/{id}/facts", post(declare))
        .route("/api/devices/{id}/facts/{key}", delete(retract))
}
