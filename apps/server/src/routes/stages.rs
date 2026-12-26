use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;

use autopilot_contracts::stages::WorkStages;

use crate::domain::stages::{assemble, load_stage_facts};
use crate::domain::workstream_agents;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn read(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let facts = load_stage_facts(&state.db, &id).await?.ok_or_else(|| ApiError::not_found("Unknown workstream."))?;
    Ok(ok(&WorkStages { workstream_id: facts.workstream.id.clone(), stages: assemble(&facts) }))
}

async fn agents(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(ok(&workstream_agents::load(&state.db, &id).await?.ok_or_else(|| ApiError::not_found("Unknown workstream."))?))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/workstreams/{id}/stages", get(read)).route("/api/workstreams/{id}/agents", get(agents))
}
