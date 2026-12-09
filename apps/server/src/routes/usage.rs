//! `GET /api/usage`: what runs consumed. `projectId` scopes the report;
//! `since` (epoch milliseconds, the app's session start) bounds it, and
//! wins over `period` (`week` or `month`), the detail view's rolling windows.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;

use crate::domain::projects;
use crate::domain::usage::{self, UsageQuery};
use crate::http::{json_response, ok, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageParams {
    project_id: Option<String>,
    since: Option<String>,
    period: Option<String>,
}

/// `since` as `Number(since)` reads it: only a finite instant after the epoch counts.
fn since_ms(value: Option<&str>) -> Option<DateTime<Utc>> {
    let ms: f64 = value?.trim().parse().ok()?;
    if !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    DateTime::from_timestamp_millis(ms.trunc() as i64)
}

async fn read(State(state): State<AppState>, Query(params): Query<UsageParams>) -> ApiResult {
    let project_id = params.project_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string);
    if let Some(id) = &project_id {
        if !projects::exists(&state.db, id).await? {
            return Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "unknown project" })));
        }
    }
    let now = Utc::now();
    let since = since_ms(params.since.as_deref()).or_else(|| match params.period.as_deref().map(str::trim) {
        Some("week") => Some(now - Duration::days(7)),
        Some("month") => Some(now - Duration::days(30)),
        _ => None,
    });
    let report = usage::report(&state.db, &UsageQuery { project_id, since, until: now, owner: crate::profile_scope::current() }).await?;
    Ok(ok(&json!({ "usage": report })))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/usage", get(read))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_is_read_as_a_positive_finite_number() {
        assert_eq!(since_ms(Some("1700000000000")).map(|at| at.timestamp_millis()), Some(1_700_000_000_000));
        assert_eq!(since_ms(Some(" 1e3 ")).map(|at| at.timestamp_millis()), Some(1000));
        for refused in ["", "0", "-5", "abc", "NaN", "inf"] {
            assert_eq!(since_ms(Some(refused)), None, "{refused}");
        }
        assert_eq!(since_ms(None), None);
    }
}
