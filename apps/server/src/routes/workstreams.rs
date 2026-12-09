//! Workstream reads: the list (`?archived=1` reads the archive), one
//! workstream, its events, newest page first, paging back with `before`
//! (a seq) and `limit` (1–2000, default 500), and the ticket its latest run
//! started from (`task-snapshot`).

use std::collections::HashMap;

use autopilot_contracts::schema::js_string_to_number;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::{run_task_snapshot, store, views};
use crate::http::{json_response, ok, ApiResult};
use crate::profile_scope;
use crate::state::AppState;

async fn list(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> ApiResult {
    let archived = matches!(params.get("archived").map(String::as_str), Some("1" | "true"));
    Ok(ok(&json!({ "workstreams": views::list_workstream_views(&state.db, archived, &profile_scope::current()).await? })))
}

async fn one(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(match views::load_workstream_view(&state.db, &id).await? {
        Some(view) => ok(&view),
        None => json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })),
    })
}

/// `Number(text)`, kept only when finite and truncated, as the TypeScript route read it.
fn finite(text: &str) -> Option<f64> {
    let value = js_string_to_number(text);
    value.is_finite().then(|| value.trunc())
}

fn page(params: &HashMap<String, String>) -> (Option<i64>, i64) {
    let before = params.get("before").filter(|raw| !raw.is_empty()).and_then(|raw| finite(raw)).map(|value| value.max(0.0) as i64);
    let limit = params.get("limit").map_or(Some(500.0), |raw| finite(raw)).map_or(500, |value| value.clamp(1.0, 2000.0) as i64);
    (before, limit)
}

async fn events(State(state): State<AppState>, Path(id): Path<String>, Query(params): Query<HashMap<String, String>>) -> ApiResult {
    let (before, limit) = page(&params);
    Ok(ok(&store::workstream_page(&state.db, &id, before, limit).await?))
}

async fn task_snapshot(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let exists: Option<i32> = sqlx::query_scalar("select 1 from workstreams where id = $1").bind(&id).fetch_optional(&state.db).await?;
    if exists.is_none() {
        return Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })));
    }
    let mut answer = json!({ "ok": true });
    if let (Some(out), serde_json::Value::Object(snapshot)) = (answer.as_object_mut(), run_task_snapshot::workstream_task_snapshot(&state.db, &id).await?) {
        out.extend(snapshot);
    }
    Ok(ok(&answer))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/workstreams", get(list))
        .route("/api/workstreams/{id}", get(one))
        .route("/api/workstreams/{id}/events", get(events))
        .route("/api/workstreams/{id}/task-snapshot", get(task_snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(query: &[(&str, &str)]) -> (Option<i64>, i64) {
        page(&query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn paging_is_read_as_number_reads_it() {
        assert_eq!(read(&[]), (None, 500));
        assert_eq!(read(&[("before", ""), ("limit", "")]), (None, 1));
        assert_eq!(read(&[("before", "-4"), ("limit", "9999")]), (Some(0), 2000));
        assert_eq!(read(&[("before", " 12.9 "), ("limit", "0x10")]), (Some(12), 16));
        assert_eq!(read(&[("before", "abc"), ("limit", "abc")]), (None, 500));
    }
}
