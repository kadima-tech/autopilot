use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::db::iso;
use crate::http::ok;
use crate::state::AppState;

async fn health() -> Response {
    ok(&json!({ "ok": true, "now": iso(chrono::Utc::now()) }))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/health", get(health))
}
