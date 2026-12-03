//! Queueing a plugin node's turn. Port of `enqueueNodeTurn` in
//! `apps/api/src/domain/chat/node-turns.ts`, for installed plugins this
//! server hosts (`turns.enqueue`). Running the turn (`NodeTurnSource`) is
//! still the TypeScript worker hub's.

use std::sync::OnceLock;

use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::ids::new_id;

fn text(input: &Value, name: &str) -> String {
    input.get(name).and_then(Value::as_str).unwrap_or_default().trim().to_string()
}

fn optional(input: &Value, name: &str) -> Option<String> {
    Some(text(input, name)).filter(|value| !value.is_empty())
}

/// Store the turn as `queued`; refuses one that names another project's workstream or ticket.
pub async fn enqueue_node_turn(db: &PgPool, input: &Value) -> Result<Value, String> {
    static AGENT: OnceLock<Regex> = OnceLock::new();
    let agent_pattern = AGENT.get_or_init(|| Regex::new(r"^[a-z0-9.-]+/[a-z0-9.-]+$").expect("valid pattern"));
    let (agent, project_id, title, objective, adapter) =
        (text(input, "agent"), text(input, "projectId"), text(input, "title"), text(input, "objective"), text(input, "adapter"));
    if !agent_pattern.is_match(&agent) {
        return Err("A node turn names its container as <plugin>/<contribution>.".into());
    }
    if project_id.is_empty() || title.is_empty() || adapter.is_empty() {
        return Err("A node turn needs a project, a title and a harness.".into());
    }
    if title.encode_utf16().count() > 200 {
        return Err("A node turn's title is at most 200 characters.".into());
    }
    if objective.encode_utf16().count() > 16_000 {
        return Err("A node turn's objective is at most 16000 characters.".into());
    }
    let fail = |err: sqlx::Error| err.to_string();
    let exists = |sql: &'static str, id: String, project: String| async move {
        sqlx::query_scalar::<_, String>(sql).bind(id).bind(project).fetch_optional(db).await
    };
    let project: Option<String> =
        sqlx::query_scalar("select id from projects where id = $1").bind(&project_id).fetch_optional(db).await.map_err(fail)?;
    if project.is_none() {
        return Err("That project does not exist.".into());
    }
    let workstream_id = optional(input, "workstreamId");
    if let Some(id) = &workstream_id {
        if exists("select id from workstreams where id = $1 and project_id = $2", id.clone(), project_id.clone()).await.map_err(fail)?.is_none() {
            return Err("That workstream is not in this project.".into());
        }
    }
    let project_task_id = optional(input, "projectTaskId");
    if let Some(id) = &project_task_id {
        if exists("select id from project_tasks where id = $1 and project_id = $2", id.clone(), project_id.clone()).await.map_err(fail)?.is_none() {
            return Err("That ticket is not in this project.".into());
        }
    }
    let id = new_id("nturn");
    let instructions: Vec<String> = input
        .get("instructions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .take(20)
        .collect();
    let model = js::truncate(input.get("model").and_then(Value::as_str).unwrap_or_default(), 120);
    sqlx::query(
        "insert into node_turns (id, project_id, agent, workstream_id, project_task_id, adapter, model, profile_id, title, objective, instructions)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::jsonb)",
    )
    .bind(&id)
    .bind(&project_id)
    .bind(&agent)
    .bind(&workstream_id)
    .bind(&project_task_id)
    .bind(&adapter)
    .bind(&model)
    .bind(optional(input, "profileId"))
    .bind(&title)
    .bind(&objective)
    .bind(json!(instructions))
    .execute(db)
    .await
    .map_err(fail)?;
    Ok(json!({ "id": id }))
}
