use std::collections::HashMap;

use autopilot_contracts::devices::declared_fact;
use autopilot_contracts::made_devices::MadeTemplateSave;
use autopilot_contracts::phones::PhonePermission;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::device_holds::{self, Reset};
use crate::domain::devices::{self, Declared};
use crate::domain::{made_devices, open_work, phones, placement};
use crate::http::{ok, ApiError, ApiResult, JsonBody};
use crate::profile_scope;
use crate::state::AppState;

async fn listed(state: &AppState) -> ApiResult {
    Ok(ok(&json!({ "ok": true, "devices": devices::list(&mut *state.db.acquire().await?).await? })))
}

async fn list(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let devices = devices::list(&mut *state.db.acquire().await?).await?;
    Ok(ok(&devices::against(&devices, query.get("needs").map(String::as_str)).map_err(ApiError::bad_request)?))
}

async fn placement(State(state): State<AppState>, Path(job_id): Path<String>) -> ApiResult {
    match placement::latest(&state.db, &job_id).await? {
        Some(placement) => Ok(ok(&json!({ "placement": placement }))),
        None => Err(ApiError::not_found("No placement is recorded for that run or turn")),
    }
}

async fn placements(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "work": open_work::list(&state.db, &profile_scope::current()).await? })))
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

async fn permit(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let answer = body.get("allowed").and_then(Value::as_str).and_then(PhonePermission::from_wire);
    let allowed = answer.ok_or_else(|| ApiError::bad_request("Say whether agents may use it: allowed is yes, no or ask"))?;
    if !phones::permit(&state.db, &id, allowed).await? {
        return Err(ApiError::not_found("Unknown phone"));
    }
    state.hub.wake();
    listed(&state).await
}

async fn reset(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    match device_holds::reset(&state.hub, &id).await? {
        Reset::Done => listed(&state).await,
        Reset::Unknown => Err(ApiError::not_found("Unknown phone")),
        Reset::Phone => Err(ApiError::bad_request("Autopilot resets only emulators and simulators it made, never a real phone")),
        Reset::InUse => Err(ApiError::new(StatusCode::CONFLICT, "It is being made, or a run is using it. Reset it when that is done.")),
    }
}

async fn templates(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "templates": made_devices::templates(&state.db).await?, "builtIn": made_devices::BUILT_IN })))
}

async fn save_template(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let save: MadeTemplateSave = serde_json::from_value(body).map_err(|err| ApiError::bad_request(err.to_string()))?;
    made_devices::save_template(&state.db, &save).await?.map_err(ApiError::bad_request)?;
    state.hub.wake();
    templates(State(state)).await
}

async fn delete_template(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    if made_devices::BUILT_IN.contains(&id.as_str()) {
        return Err(ApiError::bad_request("That template comes with Autopilot. Save one with the same name to change it."));
    }
    if !made_devices::delete_template(&state.db, &id).await? {
        return Err(ApiError::not_found("Unknown template"));
    }
    templates(State(state)).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/devices", get(list))
        .route("/api/device-templates", get(templates).post(save_template))
        .route("/api/device-templates/{id}", delete(delete_template))
        .route("/api/placements", get(placements))
        .route("/api/placements/{jobId}", get(placement))
        .route("/api/devices/{id}/facts", post(declare))
        .route("/api/devices/{id}/facts/{key}", delete(retract))
        .route("/api/attached-devices/{id}/permission", post(permit))
        .route("/api/attached-devices/{id}/reset", post(reset))
}
