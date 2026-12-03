//! `GET /api/planning/conversations/:id`: one planning conversation's read
//! model (port of the read in `apps/api/src/planning-routes.ts`;
//! `domain/planning.rs`). The other planning routes start turns or apply
//! actions and are forwarded.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;

use crate::domain::planning;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

/// `z.coerce.number().int().positive()` over `?before=`, failing with the
/// message a thrown `ZodError` carries (its issues as indented JSON).
fn before(text: &str) -> Result<i64, String> {
    let trimmed = autopilot_contracts::js::trim(text);
    let number = if trimmed.is_empty() { 0.0 } else { trimmed.parse::<f64>().unwrap_or(f64::NAN) };
    let issue = if number.is_nan() {
        r#"{
    "expected": "number",
    "code": "invalid_type",
    "received": "NaN",
    "path": [],
    "message": "Invalid input: expected number, received NaN"
  }"#
    } else if number.fract() != 0.0 || !number.is_finite() {
        r#"{
    "expected": "int",
    "format": "safeint",
    "code": "invalid_type",
    "path": [],
    "message": "Invalid input: expected int, received number"
  }"#
    } else if number <= 0.0 {
        r#"{
    "origin": "number",
    "code": "too_small",
    "minimum": 0,
    "inclusive": false,
    "path": [],
    "message": "Too small: expected number to be >0"
  }"#
    } else {
        return Ok(number as i64);
    };
    Err(format!("[\n  {issue}\n]"))
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let before = match query.get("before").filter(|text| !text.is_empty()) {
        Some(text) => Some(before(text).map_err(ApiError::bad_request)?),
        None => None,
    };
    match planning::detail(&state.db, &id, before).await? {
        Some(detail) => Ok(ok(&detail)),
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "Conversation not found")),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/planning/conversations/{id}", get(detail))
}
