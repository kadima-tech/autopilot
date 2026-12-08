//! What a client opens with: the snapshot of projects, workstreams and
//! computers (`GET /api/snapshot`) and the workspace configuration
//! (`GET /api/workspace`). Layout writes are commands.

use axum::extract::State;
use axum::routing::get;
use axum::Router;

use crate::domain::{views, workspace};
use crate::http::{ok, ApiResult};
use crate::profile_scope;
use crate::state::AppState;

async fn snapshot(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&views::load_snapshot(&state.db, &profile_scope::current()).await?))
}

async fn served(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&workspace::served_workspace(&state.db).await?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/snapshot", get(snapshot)).route("/api/workspace", get(served))
}
