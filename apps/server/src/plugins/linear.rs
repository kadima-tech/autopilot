//! Linear (`autopilot.linear`): a tracker that keeps a project's board in
//! step with a Linear team, and three agent tools that pass the project's
//! connection through to its agents.
//!
//! - The connection's settings (`LinearConfig`), the state mapping both ways,
//!   and the tracker's answers to the control plane are here.
//! - `client`: Linear's GraphQL API.
//! - `sync`: the two-way sync and the claim, over `project_tasks`.
//! - `tools`: `read`, `comment` and `write` for agents.

mod client;
mod sync;
mod tools;
#[cfg(test)]
mod tests;

use anyhow::Result;
use autopilot_contracts::js;
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use serde_json::{json, Value};
use sqlx::PgPool;

pub use client::{Graphql, LiveGraphql};
pub use sync::{claim, sync_all, sync_integration, sync_project};

use crate::domain::hosted_commands::Reach;
use crate::domain::ticket_images::{download_ticket_images, ImageRequest};
use crate::plugin_host::process::CallError;
use crate::plugin_host::ToolCaller;
use crate::plugins::native::{no_such_method, NativePlugin, NativeTool, NativeTracker, TrackerAnswer, WorkflowCall};
use client::State;

pub const LINEAR_PLUGIN_ID: &str = "autopilot.linear";

const BOARD_STATUSES: [&str; 6] = ["backlog", "planned", "in_progress", "in_review", "done", "cancelled"];

/// A project's Linear connection (`LinearConfig`), stored as JSON on its
/// integration row; the key may come from `LINEAR_API_KEY` instead.
#[derive(Debug, Clone)]
pub struct LinearConfig {
    pub api_key: String,
    pub team_id: String,
    pub team_key: Option<String>,
    /// The Linear user this install claims a ticket as.
    pub assignee_id: Option<String>,
    pub import_issues: bool,
    pub export_tasks: bool,
    pub auto_start: bool,
    /// Board column → Linear state id.
    pub state_map: IndexMap<String, String>,
    /// Linear state id → board column.
    pub status_map: IndexMap<String, String>,
    /// Who wins when both sides changed since the last pass: `local` or `remote`.
    pub conflict_policy: String,
}

fn trimmed(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|text| js::trim(text).to_string()).unwrap_or_default()
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn record(value: Option<&Value>) -> serde_json::Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    }
}

/// `parseLinearConfig`: a stored config (an object or its JSON text), with
/// `env_key` (`LINEAR_API_KEY`) standing in for a missing key.
pub fn parse_config(value: &Value, env_key: Option<&str>) -> LinearConfig {
    let raw = match value {
        Value::String(text) => record(serde_json::from_str::<Value>(text).ok().as_ref()),
        other => record(Some(other)),
    };
    let flag = |key: &str| raw.get(key).and_then(Value::as_bool).unwrap_or(true);
    let state_map = record(raw.get("stateMap"))
        .into_iter()
        .filter(|(status, _)| BOARD_STATUSES.contains(&status.as_str()))
        .filter_map(|(status, id)| non_empty(trimmed(Some(&id))).map(|id| (status, id)))
        .collect();
    let status_map = record(raw.get("statusMap"))
        .into_iter()
        .filter_map(|(state, status)| status.as_str().filter(|status| BOARD_STATUSES.contains(status)).map(|status| (state, status.to_string())))
        .collect();
    LinearConfig {
        api_key: non_empty(trimmed(raw.get("apiKey"))).unwrap_or_else(|| env_key.map(js::trim).unwrap_or_default().to_string()),
        team_id: trimmed(raw.get("teamId")),
        team_key: non_empty(trimmed(raw.get("teamKey"))),
        assignee_id: non_empty(trimmed(raw.get("assigneeId"))),
        import_issues: flag("importIssues"),
        export_tasks: flag("exportTasks"),
        auto_start: flag("autoStart"),
        state_map,
        status_map,
        conflict_policy: if raw.get("conflictPolicy").and_then(Value::as_str) == Some("remote") { "remote".into() } else { "local".into() },
    }
}

/// The key the environment lends every connection without one.
fn env_key() -> Option<String> {
    std::env::var("LINEAR_API_KEY").ok()
}

impl LinearConfig {
    pub fn configured(&self) -> bool {
        !self.api_key.is_empty() && (!self.team_id.is_empty() || self.team_key.is_some())
    }

    /// `publicConfig`: what a client may see; the key only as `hasApiKey`.
    pub fn public(&self) -> Value {
        json!({
            "hasApiKey": !self.api_key.is_empty(),
            "teamId": self.team_id,
            "teamKey": self.team_key,
            "assigneeId": self.assignee_id,
            "importIssues": self.import_issues,
            "exportTasks": self.export_tasks,
            "autoStart": self.auto_start,
            "stateMap": self.state_map,
            "statusMap": self.status_map,
            "conflictPolicy": self.conflict_policy,
        })
    }

    /// The config as `parseConfig` answers it, for `autoStart`.
    fn json(&self) -> Value {
        json!({
            "apiKey": self.api_key,
            "teamId": self.team_id,
            "teamKey": self.team_key,
            "assigneeId": self.assignee_id,
            "importIssues": self.import_issues,
            "exportTasks": self.export_tasks,
            "autoStart": self.auto_start,
            "stateMap": self.state_map,
            "statusMap": self.status_map,
            "conflictPolicy": self.conflict_policy,
        })
    }
}

/// The project's first enabled Linear connection's settings, when it has a key (`linearConfigForProject`).
pub async fn config_for_project(db: &PgPool, project_id: &str, env_key: Option<&str>) -> Result<Option<LinearConfig>> {
    let config: Option<Value> = sqlx::query_scalar(
        "select config from project_integrations where project_id = $1 and provider = 'linear' and enabled = true order by created_at asc limit 1",
    )
    .bind(project_id)
    .fetch_optional(db)
    .await?;
    Ok(config.map(|config| parse_config(&config, env_key)).filter(|config| !config.api_key.is_empty()))
}

/// `statusForLinearState`: Linear's state types are stable and its names are
/// editable, so the type decides; an explicit `statusMap` entry wins.
pub fn status_for_state(state: Option<&State>, config: &LinearConfig) -> String {
    let Some(state) = state else { return "backlog".into() };
    if let Some(explicit) = config.status_map.get(&state.id) {
        return explicit.clone();
    }
    let name = state.name.to_lowercase();
    let reviewing = ["review", "qa", "test"].iter().any(|word| name.contains(word));
    match state.kind.to_lowercase().as_str() {
        "completed" => "done",
        "canceled" => "cancelled",
        "started" if reviewing => "in_review",
        "started" => "in_progress",
        "unstarted" => "planned",
        _ => "backlog",
    }
    .into()
}

/// `linearStateForStatus`: an explicit mapping is authoritative; otherwise
/// the state type decides, and a column with no equivalent has no state.
pub fn state_for_status<'a>(status: &str, states: &'a [State], config: &LinearConfig) -> Option<&'a State> {
    if let Some(explicit) = config.state_map.get(status) {
        return states.iter().find(|state| &state.id == explicit);
    }
    let of_kind = |kind: &str| states.iter().find(|state| state.kind == kind);
    let reviewing = |state: &&State| ["review", "qa"].iter().any(|word| state.name.to_lowercase().contains(word));
    match status {
        "backlog" => of_kind("backlog").or_else(|| of_kind("triage")).or_else(|| of_kind("unstarted")),
        "planned" => of_kind("unstarted"),
        "in_progress" => states.iter().find(|state| state.kind == "started" && !reviewing(state)).or_else(|| of_kind("started")),
        "in_review" => states.iter().find(reviewing).or_else(|| of_kind("started")),
        "cancelled" => of_kind("canceled"),
        "done" => of_kind("completed"),
        _ => None,
    }
}

/// `linearImageRequest`: Linear's file host gets the key; nothing else does.
pub fn image_request(raw: &str, api_key: &str) -> Option<ImageRequest> {
    let url = url::Url::parse(raw).ok().filter(|url| url.scheme() == "https" && url.host_str() == Some("uploads.linear.app") && url.port().is_none())?;
    let headers = if api_key.is_empty() { Vec::new() } else { vec![("authorization".to_string(), api_key.to_string())] };
    Some(ImageRequest { url: url.into(), headers })
}

/// `ticket`: how a change request names a Linear card's ticket.
fn ticket(task: &Value) -> Value {
    if js::to_string(task.get("external_source")).as_deref() != Some("linear") {
        return Value::Null;
    }
    let identifier = trimmed(task.get("external_identifier"));
    if identifier.is_empty() {
        return Value::Null;
    }
    let url = non_empty(trimmed(task.get("external_url")));
    json!({
        "provider": "linear",
        "reference": identifier,
        "key": identifier,
        "url": url,
        "repository": null,
        "closes": format!("Fixes {identifier}"),
        "partOf": format!("Refs {identifier}"),
    })
}

/// `ticketImages`: the images a ticket's description embeds, downloaded with the project's key.
async fn ticket_images(db: &PgPool, task: &Value, markdown: &str) -> Result<Value> {
    let project_id = js::to_string(task.get("project_id")).unwrap_or_default();
    let config: Option<Value> = sqlx::query_scalar(
        "select config from project_integrations where project_id = $1 and provider = 'linear' and enabled = true order by created_at asc limit 1",
    )
    .bind(&project_id)
    .fetch_optional(db)
    .await?;
    let config = parse_config(&config.unwrap_or_else(|| json!({})), env_key().as_deref());
    if config.api_key.is_empty() {
        return Ok(json!([]));
    }
    Ok(Value::Array(download_ticket_images(markdown, |url| image_request(url, &config.api_key)).await))
}

pub struct LinearPlugin;

impl NativePlugin for LinearPlugin {
    fn id(&self) -> &'static str {
        LINEAR_PLUGIN_ID
    }

    fn workflow_event<'a>(&'a self, _reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { anyhow::bail!("No handler for {} on {}", call.event, call.agent) })
    }

    fn trackers(&self) -> Vec<&'static dyn NativeTracker> {
        vec![&LinearTracker]
    }

    fn tools(&self) -> Vec<NativeTool> {
        tools::declared()
    }

    fn tool_available<'a>(&'a self, reach: &'a Reach<'a>, _tool_id: &'a str, project_id: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move { config_for_project(reach.db, project_id, env_key().as_deref()).await.ok().flatten().is_some() })
    }

    fn call_tool<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, input: Value, caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let config = config_for_project(reach.db, &caller.project_id, env_key().as_deref()).await?;
            tools::call(tool_id, &input, config.as_ref(), &LiveGraphql).await
        })
    }
}

pub struct LinearTracker;

impl NativeTracker for LinearTracker {
    fn provider(&self) -> &'static str {
        "linear"
    }

    fn label(&self) -> &'static str {
        "Linear"
    }

    fn ticket_noun(&self) -> &'static str {
        "The Linear ticket"
    }

    fn governs_local_cards(&self) -> bool {
        true
    }

    fn view(&self, raw: &Value) -> Result<(Value, bool), String> {
        let config = parse_config(raw, env_key().as_deref());
        Ok((config.public(), config.configured()))
    }

    fn call<'a>(&'a self, reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<TrackerAnswer, CallError>> {
        Box::pin(async move {
            let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
            let text = |index: usize| js::to_string(args.get(index)).unwrap_or_default();
            let failed = |err: anyhow::Error| CallError::new(format!("{err:#}"));
            let env = env_key();
            let quiet = |value: Value| Ok(TrackerAnswer::quiet(value));
            match method {
                "parseConfig" => quiet(parse_config(&arg(0), env.as_deref()).json()),
                "autoStart" => quiet(Value::Bool(arg(0).get("autoStart") != Some(&Value::Bool(false)))),
                "configured" => quiet(Value::Bool(parse_config(&arg(0), env.as_deref()).configured())),
                "publicConfig" => quiet(parse_config(&arg(0), env.as_deref()).public()),
                "ticket" => quiet(ticket(&arg(0))),
                "ticketImages" => quiet(ticket_images(reach.db, &arg(0), &text(1)).await.map_err(failed)?),
                "syncProject" => {
                    let integration = arg(1).get("integrationId").and_then(Value::as_str).map(str::to_string);
                    let result = sync_project(reach.db, &LiveGraphql, &text(0), integration.as_deref(), env.as_deref()).await.map_err(failed)?;
                    Ok(TrackerAnswer { result, notified: true })
                }
                "syncAll" => {
                    let result = sync_all(reach.db, &LiveGraphql, env.as_deref()).await.map_err(failed)?;
                    let notified = result["integrations"].as_f64().unwrap_or_default() > 0.0;
                    Ok(TrackerAnswer { result, notified })
                }
                "claim" => {
                    let result = claim(reach.db, &LiveGraphql, &text(0), env.as_deref()).await.map_err(failed)?;
                    let notified = result["claimed"] == Value::Bool(true);
                    Ok(TrackerAnswer { result, notified })
                }
                _ => Err(no_such_method(method)),
            }
        })
    }
}
