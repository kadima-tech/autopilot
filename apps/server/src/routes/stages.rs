//! `GET /api/workstreams/:id/stages`: the Discovery, implementation and
//! Review stages of a workstream, as `{ workstreamId, stages }`
//! (`autopilot_contracts::stages`). New in this server, with no TypeScript
//! handler; `domain::stages` says where each stage is read from.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;

use autopilot_contracts::stages::WorkStages;

use crate::domain::stages::{assemble, load_stage_facts};
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn read(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let facts = load_stage_facts(&state.db, &id).await?.ok_or_else(|| ApiError::not_found("Unknown workstream."))?;
    Ok(ok(&WorkStages { workstream_id: facts.workstream.id.clone(), stages: assemble(&facts) }))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/workstreams/{id}/stages", get(read))
}
