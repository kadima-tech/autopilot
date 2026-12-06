//! A workstream's state as the platform recorded it, for `autopilot status`
//! and the brief a run starts with. Port of
//! `apps/plugin-host/src/domain/workstream-brief.ts`, which keeps its copy for the
//! TypeScript run start.

use autopilot_contracts::change_request::change_request_readiness;
use autopilot_contracts::domain::PushRefusalKind;
use autopilot_contracts::js;
use autopilot_contracts::workstream_attention::push_refusal_fix;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::views::{load_workstream_view, presented_change};

const MAX_ERROR: usize = 600;

fn field(view: &Value, key: &str) -> Value {
    view.get(key).cloned().unwrap_or(Value::Null)
}

/// The workstream's state, or `None` for an unknown workstream. `run_id` is the run asking, left out of `previousRun`.
pub async fn load_workstream_state(db: &PgPool, workstream_id: &str, run_id: &str) -> sqlx::Result<Option<Value>> {
    let Some(view) = load_workstream_view(db, workstream_id).await? else { return Ok(None) };
    let row = sqlx::query(
        "select w.head_sha, w.unpushed_runtime_id, w.unpushed_sha, w.unpushed_refused, r.name as unpushed_runtime_name
           from workstreams w left join runtimes r on r.id = w.unpushed_runtime_id
          where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let previous = sqlx::query(
        "select id, status, error from runs
          where workstream_id = $1 and id is distinct from $2 and status in ('completed', 'failed', 'cancelled')
          order by created_at desc limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    let text = |name: &str| row.as_ref().and_then(|row| row.try_get::<Option<String>, _>(name).ok().flatten()).filter(|text| !text.is_empty());
    let unpushed = match (text("unpushed_runtime_id"), text("unpushed_sha")) {
        (Some(runtime_id), Some(sha)) => {
            let refused = text("unpushed_refused");
            let fix = refused.as_deref().map(|kind| push_refusal_fix(PushRefusalKind::from_wire(kind).unwrap_or(PushRefusalKind::Other)));
            json!({
                "computer": text("unpushed_runtime_name").unwrap_or(runtime_id),
                "sha": sha,
                "refused": refused,
                "fix": fix,
            })
        }
        _ => Value::Null,
    };
    let change_request = match view.get("changeRequest").and_then(Value::as_object) {
        Some(change) => {
            let mut answer = Map::new();
            for key in ["url", "number", "state"] {
                if let Some(value) = change.get(key) {
                    answer.insert(key.into(), value.clone());
                }
            }
            answer.insert("readiness".into(), json!(change_request_readiness(Some(&presented_change(change)))));
            Value::Object(answer)
        }
        None if js::truthy(view.get("prUrl")) => json!({
            "url": field(&view, "prUrl"),
            "number": view.get("prNumber").filter(|number| !number.is_null()).cloned().unwrap_or(json!(0)),
            "state": "open",
            "readiness": "unknown",
        }),
        None => Value::Null,
    };
    let previous_run = match previous {
        Some(previous) => {
            let error: Option<String> = previous.try_get("error")?;
            json!({
                "id": previous.try_get::<String, _>("id")?,
                "status": previous.try_get::<Option<String>, _>("status")?,
                "error": error.filter(|error| !error.is_empty()).map(|error| js::truncate(&error, MAX_ERROR)),
            })
        }
        None => Value::Null,
    };
    let attentions: Vec<Value> = view
        .get("attentions")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(|item| json!({ "kind": field(item, "kind"), "severity": field(item, "severity"), "title": field(item, "title") })).collect())
        .unwrap_or_default();
    Ok(Some(json!({
        "workstreamId": field(&view, "id"),
        "title": field(&view, "title"),
        "branch": field(&view, "branch"),
        "baseBranch": field(&view, "baseBranch"),
        "status": field(&view, "status"),
        "version": field(&view, "version"),
        "presentation": field(&view, "presentation"),
        "headSha": text("head_sha"),
        "unpushed": unpushed,
        "changeRequest": change_request,
        "ci": field(&view, "ci"),
        "previousRun": previous_run,
        "attentions": attentions,
    })))
}

fn ci_line(ci: &Value) -> String {
    let Some(ci) = ci.as_object() else { return "CI: not read yet.".into() };
    let text = |key: &str| ci.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let state = js::to_string(ci.get("state")).unwrap_or_else(|| "undefined".into());
    if state != "ok" {
        return format!("CI: could not be read ({state}).");
    }
    let Some(status) = text("status") else { return "CI: nothing has run on this branch yet.".into() };
    match text("conclusion") {
        Some(conclusion) => format!("CI: {status} ({conclusion})."),
        None => format!("CI: {status}."),
    }
}

/// The state as lines a person or an agent reads.
pub fn workstream_state_lines(state: &Value) -> Vec<String> {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    let mut lines = Vec::new();
    let previous = &state["previousRun"];
    if previous.is_object() {
        lines.push(match text(previous, "status").as_deref() {
            Some("failed") => format!("The previous run failed: {}", text(previous, "error").unwrap_or_else(|| "no reason was recorded".into())),
            Some("cancelled") => "The previous run was stopped before it finished.".into(),
            _ => "The previous run completed.".into(),
        });
    }
    lines.push(format!("State: {}.", js::to_string(state["presentation"].get("label")).unwrap_or_else(|| "undefined".into())));
    let unpushed = &state["unpushed"];
    if unpushed.is_object() {
        let sha = text(unpushed, "sha").unwrap_or_default();
        lines.push(format!(
            "Commits ({}) exist only on {}; the forge does not have them.",
            js::slice(&sha, 0, 7),
            text(unpushed, "computer").unwrap_or_default()
        ));
        if let Some(fix) = text(unpushed, "fix") {
            lines.push(format!("The forge refused them, and will again until this is fixed: {fix}"));
        }
    } else if let Some(head) = text(state, "headSha") {
        lines.push(format!("The forge has the branch {} at {}.", text(state, "branch").unwrap_or_default(), js::slice(&head, 0, 7)));
    }
    let change = &state["changeRequest"];
    lines.push(if change.is_object() {
        let readiness = text(change, "readiness").unwrap_or_default();
        let shown = if readiness == "unknown" { js::to_string(change.get("state")).unwrap_or_else(|| "undefined".into()) } else { readiness };
        format!("Pull request: {} ({shown}).", js::to_string(change.get("url")).unwrap_or_else(|| "undefined".into()))
    } else {
        "No pull request is open yet.".into()
    });
    if change.is_object() || state["ci"].is_object() {
        lines.push(ci_line(&state["ci"]));
    }
    for item in state["attentions"].as_array().into_iter().flatten() {
        lines.push(format!("Waiting on the user: {}", js::to_string(item.get("title")).unwrap_or_else(|| "undefined".into())));
    }
    lines
}

const STATUS_TOOL_LINE: &str =
    "Check before you claim: run `autopilot status` to read this state again at any point (pushed commits, pull request, CI, what waits on the user).";

/// `workstreamBrief`: the brief a run of a workstream starts with; a first run has no state to report.
pub fn workstream_brief(state: &Value, status_tool: bool) -> String {
    if !state["previousRun"].is_object() {
        return if status_tool { format!("\n\n{STATUS_TOOL_LINE}") } else { String::new() };
    }
    let mut lines = vec![String::new(), String::new(), "## Where this work stands (recorded by the platform)".to_string()];
    lines.extend(workstream_state_lines(state).into_iter().map(|line| format!("- {line}")));
    lines.push("Describe the state as this says it is: do not report work as pushed or a pull request as open unless it says so.".into());
    if status_tool {
        lines.push(STATUS_TOOL_LINE.into());
    }
    lines.join("\n")
}

/// `runKickoffBrief`: the kickoff brief for `run_id` of a workstream.
pub async fn run_kickoff_brief(db: &PgPool, workstream_id: &str, run_id: &str, status_tool: bool) -> sqlx::Result<String> {
    Ok(load_workstream_state(db, workstream_id, run_id).await?.map(|state| workstream_brief(&state, status_tool)).unwrap_or_default())
}
