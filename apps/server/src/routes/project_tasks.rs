use std::collections::HashMap;

use autopilot_contracts::js;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::domain::hosted_commands::Reach;
use crate::domain::job_needs;
use crate::domain::project_tasks::{get_project_task_view, list_project_task_views};
use crate::http::{error, ok, ApiResult};
use crate::state::AppState;

fn scope(params: &HashMap<String, String>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let named = params.get("projectId").filter(|id| !id.is_empty()).cloned();
    let listed = params.get("projectIds").map(String::as_str).unwrap_or_default().split(',').map(|id| js::trim(id).to_string());
    for id in named.into_iter().chain(listed).filter(|id| !id.is_empty()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

async fn list(State(state): State<AppState>, Query(params): Query<HashMap<String, String>>) -> ApiResult {
    Ok(ok(&json!({ "tasks": list_project_task_views(&state.db, &scope(&params)).await? })))
}

async fn one(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(match get_project_task_view(&state.db, &id).await? {
        Some(task) => ok(&json!({ "task": task })),
        None => error(StatusCode::NOT_FOUND, "Unknown task"),
    })
}

async fn needs(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let reach = Reach { db: &state.db, data_dir: &state.config.data_dir, host: &state.plugin_host, hub: Some(&state.hub) };
    Ok(match job_needs::of_ticket(&reach, &id).await? {
        Some(needs) => ok(&json!({ "needs": needs })),
        None => error(StatusCode::NOT_FOUND, "Unknown task"),
    })
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/project-tasks", get(list)).route("/api/project-tasks/{id}", get(one)).route("/api/project-tasks/{id}/needs", get(needs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_is_each_named_project_once() {
        let params: HashMap<String, String> = [("projectId", "a"), ("projectIds", " b, a,,c ")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        assert_eq!(scope(&params), vec!["a", "b", "c"]);
        assert!(scope(&HashMap::new()).is_empty());
    }
}
