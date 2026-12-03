//! A finished task's run, build and test steps, running one on this machine,
//! and what the reviewer's Verify step is doing now. Port of
//! `apps/api/src/verify-routes.ts`. What a step runs is read from the
//! project's playbook here, never from the request; the step's process is
//! this server's (`domain/step_runs.rs`).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::Row;

use crate::domain::app_settings::effective_configuration;
use crate::domain::checkout_provisioning::verify_activity_view;
use crate::domain::forge_workspace::forge_terminal_message;
use crate::domain::project_playbook::project_playbook;
use crate::domain::repo_manager::home_path;
use crate::domain::step_runs::StepRunInput;
use crate::domain::verify_steps::{step_argv, verify_steps, worker_commands};
use crate::http::{json_response, ApiResult};
use crate::state::AppState;

struct Loaded {
    steps: Vec<Value>,
    checkout: String,
    unavailable: Option<String>,
}

async fn load(state: &AppState, workstream_id: &str) -> anyhow::Result<Option<Loaded>> {
    let row = sqlx::query(
        "select w.id, w.workspace_mode, p.configuration,
                (select rt.name from runs r join runtimes rt on rt.id = r.runtime_id
                  where r.workstream_id = w.id order by r.created_at desc limit 1) as runtime_name,
                (select r.id from runs r where r.workstream_id = w.id order by r.created_at desc limit 1) as run_id
           from workstreams w join projects p on p.id = w.project_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let run_id: Option<String> = row.try_get("run_id")?;
    let payloads: Vec<Value> = match &run_id {
        Some(run_id) => {
            sqlx::query_scalar("select payload from events where run_id = $1 and type = 'tool.call' order by seq asc").bind(run_id).fetch_all(&state.db).await?
        }
        None => Vec::new(),
    };
    let configuration: Option<Value> = row.try_get("configuration")?;
    let effective = effective_configuration(&state.db, configuration.as_ref().unwrap_or(&Value::Null)).await?;
    let steps = verify_steps(&project_playbook(&Value::Object(effective)), &worker_commands(&payloads));
    let checkout = home_path(&state.config.data_dir, workstream_id).to_string_lossy().into_owned();
    let workspace_mode: Option<String> = row.try_get("workspace_mode")?;
    let unavailable = if workspace_mode.as_deref() == Some("forge") {
        Some(forge_terminal_message(row.try_get::<Option<String>, _>("runtime_name")?.as_deref()))
    } else if !tokio::fs::metadata(&checkout).await.is_ok_and(|meta| meta.is_dir()) {
        Some("The checkout for this run could not be located. Local execution is unavailable.".to_string())
    } else {
        None
    };
    Ok(Some(Loaded { steps, checkout, unavailable }))
}

fn not_found() -> ApiResult {
    Ok(json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" })))
}

async fn steps(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let Some(loaded) = load(&state, &id).await? else { return not_found() };
    Ok(json_response(StatusCode::OK, &json!({ "steps": loaded.steps, "checkout": loaded.checkout, "unavailable": loaded.unavailable })))
}

async fn run_step(State(state): State<AppState>, Path((id, step)): Path<(String, String)>) -> ApiResult {
    let Some(loaded) = load(&state, &id).await? else { return not_found() };
    if let Some(unavailable) = loaded.unavailable {
        return Ok(json_response(StatusCode::BAD_REQUEST, &json!({ "error": unavailable })));
    }
    let Some(found) = loaded.steps.iter().find(|candidate| candidate["id"] == step.as_str()) else {
        return Ok(json_response(StatusCode::BAD_REQUEST, &json!({ "error": "This run has no such step." })));
    };
    let command = found["command"].as_str().unwrap_or_default().to_string();
    let run = state.step_runs.start(StepRunInput {
        workstream_id: id,
        step_id: step,
        argv: step_argv(&command),
        command,
        cwd: loaded.checkout,
    });
    Ok(json_response(StatusCode::OK, &json!({ "run": run })))
}

async fn verify_status(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(json_response(StatusCode::OK, &verify_activity_view(&state.db, &id).await?))
}

#[derive(serde::Deserialize)]
struct After {
    after: Option<String>,
}

async fn read_run(State(state): State<AppState>, Path(id): Path<String>, Query(query): Query<After>) -> ApiResult {
    let after = js::parse_int(query.after.as_deref().unwrap_or("0"));
    let after = if after.is_finite() && after > 0.0 { after as usize } else { 0 };
    match state.step_runs.read(&id, after) {
        Some(read) => Ok(json_response(StatusCode::OK, &read)),
        None => not_found(),
    }
}

async fn stop_run(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    match state.step_runs.stop(&id) {
        Some(run) => Ok(json_response(StatusCode::OK, &json!({ "run": run }))),
        None => not_found(),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/workstreams/{id}/verify-steps", get(steps))
        .route("/api/workstreams/{id}/verify-steps/{step}/run", post(run_step))
        .route("/api/workstreams/{id}/verify-status", get(verify_status))
        .route("/api/step-runs/{id}", get(read_run).delete(stop_run))
}
