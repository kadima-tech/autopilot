//! A project's rough notes: `GET /api/projects/:id/notes` (search and
//! lifecycle filters run here, so the collection never ships every body) and
//! `GET /api/projects/:id/notes/:noteId`.

use autopilot_contracts::domain::ProjectNoteStatus;
use autopilot_contracts::parse_opt;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use serde_json::json;

use crate::domain::project_notes::{self, NoteFilter};
use crate::domain::projects;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    status: Option<String>,
    q: Option<String>,
    include_archived: Option<String>,
    include_dismissed: Option<String>,
}

fn flag(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true"))
}

async fn known_project(state: &AppState, project_id: &str) -> Result<(), ApiError> {
    if projects::exists(&state.db, project_id).await? {
        Ok(())
    } else {
        Err(ApiError::not_found("Unknown project"))
    }
}

async fn list(State(state): State<AppState>, Path(project_id): Path<String>, Query(query): Query<ListQuery>) -> ApiResult {
    known_project(&state, &project_id).await?;
    let requested = query.status.as_deref().map(str::trim).filter(|status| !status.is_empty());
    let status = match requested {
        Some(text) => Some(parse_opt::<ProjectNoteStatus>(&json!(text)).ok_or_else(|| ApiError::bad_request("Unknown note status"))?),
        None => None,
    };
    let filter = NoteFilter {
        status,
        query: query.q.unwrap_or_default(),
        include_archived: flag(query.include_archived.as_deref()),
        include_dismissed: flag(query.include_dismissed.as_deref()),
    };
    let notes = project_notes::list(&state.db, &project_id, &filter).await?;
    Ok(ok(&json!({ "notes": notes })))
}

async fn detail(State(state): State<AppState>, Path((project_id, note_id)): Path<(String, String)>) -> ApiResult {
    known_project(&state, &project_id).await?;
    let note = project_notes::detail(&state.db, &project_id, &note_id).await?.ok_or_else(|| ApiError::not_found("Unknown note"))?;
    Ok(ok(&json!({ "note": note })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/projects/{project_id}/notes", get(list))
        .route("/api/projects/{project_id}/notes/{note_id}", get(detail))
}
