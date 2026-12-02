//! The worker computers: the list, the operator's approve, reject and remove
//! decisions, and how many agents each runs at once. Each answers with the
//! list as it now stands. The worker hub is told in the decision's
//! transaction (`runtime-control`, for the TypeScript hub) and, when this
//! server holds the connections, directly after it commits: approving trusts
//! the open connection, rejecting or removing closes it.

use autopilot_contracts::computers::MAX_AGENTS_PER_COMPUTER;
use autopilot_contracts::schema::js_to_number;
use autopilot_contracts::stream::{runtime_control, RuntimeControlAction};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::approvals::{self, Decision, Subject};
use crate::domain::runtimes;
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::http::{ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;
use crate::stream;

const UNKNOWN: &str = "Unknown runtime";

async fn listed(state: &AppState) -> ApiResult {
    Ok(ok(&json!({ "ok": true, "runtimes": runtimes::list(&state.db).await? })))
}

async fn list(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&json!({ "runtimes": runtimes::list(&state.db).await? })))
}

async fn decide(state: &AppState, id: &str, decision: Decision) -> ApiResult {
    let notice = match decision {
        Decision::Approve => runtime_control(id, RuntimeControlAction::Approved, None),
        Decision::Reject => runtime_control(id, RuntimeControlAction::Disconnect, Some((4003, "runtime rejected"))),
        Decision::Remove => runtime_control(id, RuntimeControlAction::Disconnect, Some((4004, "runtime removed"))),
    };
    if !approvals::decide(&state.db, Subject::Runtime, id, decision, SETTINGS_ACTOR, Some(&notice)).await? {
        return Err(ApiError::not_found(UNKNOWN));
    }
    if let Some(hub) = &state.hub {
        hub.reconcile(Some(id)).await;
    }
    listed(state).await
}

async fn approve(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    decide(&state, &id, Decision::Approve).await
}

async fn reject(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    decide(&state, &id, Decision::Reject).await
}

async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    decide(&state, &id, Decision::Remove).await
}

/// `maxConcurrent` as the route reads it: absent or null is "follow the worker", otherwise a whole number in range.
fn requested_limit(body: &Value) -> Result<Option<i64>, ApiError> {
    let given = body.get("maxConcurrent").filter(|value| !value.is_null());
    let Some(given) = given else { return Ok(None) };
    let number = js_to_number(Some(given));
    if number.fract() == 0.0 && number >= 1.0 && number <= MAX_AGENTS_PER_COMPUTER as f64 {
        Ok(Some(number as i64))
    } else {
        Err(ApiError::bad_request(format!("Choose a whole number from 1 to {MAX_AGENTS_PER_COMPUTER}.")))
    }
}

async fn limit(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let limit = requested_limit(&body)?;
    let mut tx = state.db.begin().await?;
    if !runtimes::set_limit(&mut tx, &id, limit).await? {
        return Err(ApiError::not_found(UNKNOWN));
    }
    stream::publish(&mut tx, &runtime_control(&id, RuntimeControlAction::Limit, None)).await?;
    tx.commit().await?;
    listed(&state).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/runtimes", get(list))
        .route("/api/runtimes/{id}/approve", post(approve))
        .route("/api/runtimes/{id}/reject", post(reject))
        .route("/api/runtimes/{id}/remove", post(remove))
        .route("/api/runtimes/{id}/limit", post(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_is_a_whole_number_in_range_or_nothing() {
        assert_eq!(requested_limit(&json!({})).ok(), Some(None));
        assert_eq!(requested_limit(&json!({ "maxConcurrent": null })).ok(), Some(None));
        assert_eq!(requested_limit(&json!({ "maxConcurrent": 3 })).ok(), Some(Some(3)));
        assert_eq!(requested_limit(&json!({ "maxConcurrent": "4" })).ok(), Some(Some(4)));
        for refused in [json!(0), json!(2.5), json!(65), json!("x"), json!(-1)] {
            assert!(requested_limit(&json!({ "maxConcurrent": refused })).is_err(), "{refused}");
        }
    }
}
