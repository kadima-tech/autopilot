//! The routing authoring endpoints. Port of `apps/api/src/routing-routes.ts`.
//! Every validation and dry run goes through the shared contract engine, so
//! the native canvas, the ordered form and the control plane cannot drift.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use autopilot_contracts::routing::{
    config_record, describe_routing_node_kinds, RoutingSample, RoutingSampleTask, RoutingSelection,
    RoutingSelectionMode,
};
use autopilot_contracts::views::project_harness_policy;

use crate::domain::routing::{self, Refusal};
use crate::http::{error, json_response, ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

#[derive(Deserialize)]
struct ProjectQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

fn project_id_from(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(autopilot_contracts::js::trim).unwrap_or_default().to_string()
}

fn required_project(query: &ProjectQuery) -> Result<String, ApiError> {
    let id = project_id_from(query.project_id.clone().map(Value::String).as_ref());
    if id.is_empty() {
        return Err(ApiError::bad_request("projectId is required"));
    }
    Ok(id)
}

async fn project_exists(state: &AppState, id: &str) -> Result<(), ApiError> {
    let found: Option<i32> =
        sqlx::query_scalar("select 1 from projects where id = $1").bind(id).fetch_optional(&state.db).await?;
    found.map(|_| ()).ok_or_else(|| ApiError::not_found("Unknown project."))
}

/// Accept both `{ projectId, policy: {...} }` and a flat policy payload.
fn policy_body(value: &Value) -> (String, Value) {
    let body = config_record(value);
    let project_id = project_id_from(body.get("projectId"));
    let policy = body.get("policy").cloned().unwrap_or_else(|| Value::Object(body.clone()));
    (project_id, policy)
}

fn sample_from(value: Option<&Value>) -> RoutingSample {
    let row = value.map(config_record).unwrap_or_default();
    let task = row.get("task").map(config_record).unwrap_or_default();
    let string = |map: &Map<String, Value>, key: &str| map.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let risk = Some(string(&task, "risk")).filter(|risk| !risk.is_empty()).unwrap_or_else(|| "low".into());
    RoutingSample {
        prompt: string(&row, "prompt"),
        task: RoutingSampleTask {
            title: string(&task, "title"),
            objective: string(&task, "objective"),
            risk,
            project_id: Some(string(&task, "projectId")).filter(|id| !id.is_empty()),
            tags: task
                .get("tags")
                .and_then(Value::as_array)
                .map(|tags| tags.iter().filter_map(Value::as_str).map(str::to_string).collect()),
        },
        attributes: None,
    }
}

/// `{ ok: false, error, report? }` with a 400.
fn refused(refusal: Refusal) -> Response {
    let mut body = json!({ "ok": false, "error": refusal.error });
    if let Some(report) = refusal.report {
        body["report"] = serde_json::to_value(report).unwrap_or(Value::Null);
    }
    json_response(StatusCode::BAD_REQUEST, &body)
}

async fn node_kinds() -> Response {
    ok(&json!({ "nodeKinds": describe_routing_node_kinds(None) }))
}

async fn catalog(State(state): State<AppState>, Query(query): Query<ProjectQuery>) -> ApiResult {
    let project_id = required_project(&query)?;
    let configuration = routing::project_configuration(&state.db, &project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Unknown project."))?;
    let catalog = routing::load_routing_catalog(&state.db).await?;
    Ok(ok(&json!({
        "catalog": catalog.values().collect::<Vec<_>>(),
        "allowedHarnesses": project_harness_policy(&configuration).allowed_harnesses,
    })))
}

async fn list_policies(State(state): State<AppState>, Query(query): Query<ProjectQuery>) -> ApiResult {
    let project_id = required_project(&query)?;
    project_exists(&state, &project_id).await?;
    Ok(ok(&json!({
        "policies": routing::list_routing_policies(&state.db, &project_id).await?,
        "selection": routing::load_routing_selection(&state.db, &project_id).await?,
    })))
}

async fn get_policy(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let policy = routing::get_routing_policy(&state.db, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("Unknown routing policy."))?;
    Ok(ok(&json!({ "policy": policy })))
}

async fn create_policy(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let (project_id, policy) = policy_body(&body);
    if project_id.is_empty() {
        return Err(ApiError::bad_request("projectId is required"));
    }
    Ok(match routing::create_routing_policy(&state.db, &project_id, &policy).await? {
        Ok(policy) => ok(&json!({ "ok": true, "policy": policy })),
        Err(refusal) => refused(refusal),
    })
}

async fn update_policy(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let policy = config_record(&body).get("policy").cloned().unwrap_or(body);
    Ok(match routing::update_routing_policy(&state.db, &id, &policy).await? {
        Ok(policy) => ok(&json!({ "ok": true, "policy": policy })),
        Err(refusal) => refused(refusal),
    })
}

async fn archive_policy(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    Ok(match routing::archive_routing_policy(&state.db, &id).await? {
        Ok(()) => ok(&json!({ "ok": true })),
        Err(refusal) => error(StatusCode::BAD_REQUEST, &refusal.error),
    })
}

async fn validate(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let (project_id, policy) = policy_body(&body);
    if project_id.is_empty() {
        return Err(ApiError::bad_request("projectId is required"));
    }
    Ok(ok(&routing::validate_policy_draft(&state.db, &project_id, &policy).await?))
}

async fn dry_run(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let (project_id, policy) = policy_body(&body);
    if project_id.is_empty() {
        return Err(ApiError::bad_request("projectId is required"));
    }
    let mut draft = config_record(&policy);
    if !autopilot_contracts::js::truthy(draft.get("name")) {
        let parsed = routing::parse_policy_draft(&policy).name;
        draft.insert("name".into(), json!(if parsed.is_empty() { "Draft policy".to_string() } else { parsed }));
    }
    let sample = sample_from(config_record(&body).get("sample"));
    Ok(ok(&routing::dry_run_policy_draft(&state.db, &project_id, &Value::Object(draft), &sample).await?))
}

async fn get_selection(State(state): State<AppState>, Query(query): Query<ProjectQuery>) -> ApiResult {
    let project_id = required_project(&query)?;
    project_exists(&state, &project_id).await?;
    Ok(ok(&json!({ "selection": routing::load_routing_selection(&state.db, &project_id).await? })))
}

async fn save_selection(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let body = config_record(&body);
    let project_id = project_id_from(body.get("projectId"));
    if project_id.is_empty() {
        return Err(ApiError::bad_request("projectId is required"));
    }
    let selection = body.get("selection").map(config_record).unwrap_or_default();
    let mode = if selection.get("mode").and_then(Value::as_str) == Some("policy") {
        RoutingSelectionMode::Policy
    } else {
        RoutingSelectionMode::Automatic
    };
    let requested = RoutingSelection {
        mode,
        policy_id: selection.get("policyId").and_then(Value::as_str).map(str::to_string),
        account_id: selection.get("accountId").and_then(Value::as_str).map(|account| Some(account.to_string())),
    };
    Ok(match routing::save_routing_selection(&state.db, &project_id, &requested).await? {
        Ok(selection) => ok(&json!({ "ok": true, "selection": selection })),
        Err(refusal) => error(StatusCode::BAD_REQUEST, &refusal.error),
    })
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/routing/node-kinds", get(node_kinds))
        .route("/api/routing/catalog", get(catalog))
        .route("/api/routing/policies", get(list_policies).post(create_policy))
        .route("/api/routing/policies/validate", post(validate))
        .route("/api/routing/policies/dry-run", post(dry_run))
        .route("/api/routing/policies/{id}", get(get_policy).put(update_policy).delete(archive_policy))
        .route("/api/routing/selection", get(get_selection).put(save_selection))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_policy_body_may_be_wrapped_or_flat() {
        let (project, policy) = policy_body(&json!({ "projectId": " p1 ", "policy": { "name": "A" } }));
        assert_eq!((project.as_str(), policy), ("p1", json!({ "name": "A" })));
        let (project, policy) = policy_body(&json!({ "projectId": "p1", "name": "B" }));
        assert_eq!(project, "p1");
        assert_eq!(policy["name"], "B");
        let (project, policy) = policy_body(&Value::Null);
        assert_eq!((project.as_str(), policy), ("", json!({})));
    }

    #[test]
    fn a_sample_defaults_the_risk_and_keeps_only_string_tags() {
        let sample = sample_from(Some(&json!({ "prompt": "hi", "task": { "title": "T", "tags": ["a", 1], "projectId": "" } })));
        assert_eq!(sample.prompt, "hi");
        assert_eq!(sample.task.risk, "low");
        assert_eq!(sample.task.tags, Some(vec!["a".to_string()]));
        assert_eq!(sample.task.project_id, None);
        assert_eq!(sample_from(None).task.title, "");
    }
}
