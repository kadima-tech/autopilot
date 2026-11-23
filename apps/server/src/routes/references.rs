//! `GET /api/references?ids=ws_…,run_…,paction_…,pnote_…`: the names behind
//! reference ids in chat text, as `{ references }`. The TypeScript handler
//! (`apps/api/src/routes.ts`) is the reference `tests/references.rs` holds
//! this to, and answers when the TypeScript API runs alone.

use axum::extract::{Query, State};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use serde_json::json;

use crate::domain::references::{parse_ids, resolve, MAX_IDS};
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
struct ReferencesQuery {
    ids: Option<String>,
}

async fn read(State(state): State<AppState>, Query(query): Query<ReferencesQuery>) -> ApiResult {
    let ids = parse_ids(query.ids.as_deref().unwrap_or_default());
    if ids.len() > MAX_IDS {
        return Err(ApiError::bad_request(format!("Ask for at most {MAX_IDS} references at once.")));
    }
    let references = resolve(&state.db, &ids).await?;
    Ok(ok(&json!({ "references": references })))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/references", get(read))
}
