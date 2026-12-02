//! `GET /api/workstreams/:id/events`: a workstream's events, newest page
//! first, paging back with `before` (a seq) and `limit` (1–2000, default 500).

use std::collections::HashMap;

use autopilot_contracts::schema::js_string_to_number;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::Router;

use crate::domain::store;
use crate::http::{ok, ApiResult};
use crate::state::AppState;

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

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/workstreams/{id}/events", get(events))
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
