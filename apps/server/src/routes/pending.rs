use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;

use crate::domain::pending::{self, Cursor, HANDLED_PAGE, HANDLED_PAGE_MAX};
use crate::http::{error, ok, ApiResult};
use crate::profile_scope;
use crate::state::AppState;

async fn waiting(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    Ok(ok(&pending::feed(&state.db, &profile_scope::current(), query.get("projectId").map(String::as_str)).await?))
}

async fn handled(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let before = match query.get("before").map(|text| Cursor::parse(text)) {
        Some(None) => return Ok(error(StatusCode::BAD_REQUEST, "`before` is the `nextCursor` of an earlier page.")),
        given => given.flatten(),
    };
    let limit = match query.get("limit").map(|text| text.parse::<i64>()) {
        None => HANDLED_PAGE,
        Some(Ok(limit)) if (1..=HANDLED_PAGE_MAX).contains(&limit) => limit,
        Some(_) => return Ok(error(StatusCode::BAD_REQUEST, &format!("`limit` is a number from 1 to {HANDLED_PAGE_MAX}."))),
    };
    let project = query.get("projectId").map(String::as_str);
    Ok(ok(&pending::handled(&state.db, &profile_scope::current(), project, before.as_ref(), limit).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/pending", get(waiting)).route("/api/pending/handled", get(handled))
}
