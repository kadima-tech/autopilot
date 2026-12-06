//! One ticket's worker harness/account/model choice as the board shows it.
//! Port of `apps/plugin-host/src/domain/task-worker.ts`: the board's view and what a
//! run start routes to (`storedTaskWorker`, `taskWorkerRequest`).

use autopilot_contracts::harnesses::harness_definition;
use autopilot_contracts::js;
use autopilot_contracts::planning::PlanningSettings;
use autopilot_contracts::schema::{parse, parse_opt};
use autopilot_contracts::views::{ProjectHarnessPolicy, ProjectTaskWorkerChoice, ProjectTaskWorkerDefault};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::accounts;
use crate::domain::harness_resolver::{
    account_not_configured, account_required, harness_availability, resolve_workstream_override, HarnessAccounts, HarnessAvailability,
};

/// The project's planning settings, with the schema's defaults for old projects.
pub fn planning_settings_from(configuration: &Value) -> PlanningSettings {
    let planning = match crate::db::stored_json(configuration) {
        Value::Object(config) => config.get("planning").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!({})),
        _ => json!({}),
    };
    parse_opt(&planning).unwrap_or_else(|| parse(&json!({})).expect("empty planning settings parse"))
}

/// A trimmed, non-empty text column.
fn trimmed(row: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js::trim(row.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_string())
}

fn harness_name(adapter: &str) -> String {
    harness_definition(adapter)
        .and_then(|definition| [Some(definition.spec.name.clone()), definition.short_name.clone()].into_iter().flatten().find(|name| !name.is_empty()))
        .unwrap_or_else(|| adapter.to_string())
}

fn worker_label(adapter: Option<&str>, model: Option<&str>) -> String {
    let Some(adapter) = adapter else { return "automatic routing".to_string() };
    match model {
        Some(model) => format!("{} · {model}", harness_name(adapter)),
        None => format!("{} · harness default", harness_name(adapter)),
    }
}

/// The project default a ticket without its own choice runs on.
pub fn project_worker_default(settings: &PlanningSettings) -> ProjectTaskWorkerDefault {
    let present = |value: &Option<String>| value.as_deref().map(js::trim).filter(|text| !text.is_empty()).map(str::to_string);
    let adapter = present(&settings.worker_adapter);
    let model = adapter.as_ref().and_then(|_| present(&settings.worker_model));
    ProjectTaskWorkerDefault { label: worker_label(adapter.as_deref(), model.as_deref()), adapter, model, profile_id: None }
}

/// The view of a ticket whose project is unknown: no project default.
pub fn default_task_worker_view() -> ProjectTaskWorkerChoice {
    ProjectTaskWorkerChoice {
        explicit: false,
        adapter: None,
        model: None,
        profile_id: None,
        label: "Project default · automatic routing".to_string(),
        blocking: None,
        project: ProjectTaskWorkerDefault { adapter: None, model: None, profile_id: None, label: "automatic routing".to_string() },
    }
}

pub struct TaskWorkerAvailability {
    pub availability: HarnessAvailability,
    pub accounts: HarnessAccounts,
}

/// The one fleet/account snapshot a page of tickets is checked against.
pub async fn task_worker_availability(db: &PgPool) -> anyhow::Result<TaskWorkerAvailability> {
    let runtimes = sqlx::query("select name, capabilities from runtimes where status = 'online' order by last_seen desc")
        .fetch_all(db)
        .await?
        .iter()
        .map(|row| Ok((row.try_get::<Option<String>, _>("name")?.unwrap_or_default(), row.try_get::<Option<Value>, _>("capabilities")?.unwrap_or(Value::Null))))
        .collect::<sqlx::Result<Vec<_>>>()?;
    let accounts = accounts::configured(db).await?;
    Ok(TaskWorkerAvailability { availability: harness_availability(&runtimes, &accounts), accounts })
}

/// Whether an explicit choice can run now, through the run start's resolver;
/// the sentence naming the missing piece when it cannot.
fn worker_choice_problem(adapter: &str, model: Option<&str>, profile_id: Option<&str>, policy: &ProjectHarnessPolicy, fleet: &TaskWorkerAvailability) -> Option<String> {
    let resolved = match resolve_workstream_override(policy, adapter, model, &fleet.availability) {
        Ok(resolved) => resolved,
        Err(error) => return Some(error),
    };
    if resolved == "scripted" {
        return None;
    }
    let configured = fleet.accounts.get(adapter).map(Vec::as_slice).unwrap_or_default();
    if configured.is_empty() {
        return Some(account_required(adapter));
    }
    profile_id.filter(|profile| !configured.iter().any(|id| id == profile)).map(|_| account_not_configured(adapter))
}

/// Where a run's harness/account/model choice came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorkerChoiceSource {
    Request,
    Task,
    Project,
}

#[derive(Clone, Debug)]
pub struct WorkerChoice {
    pub adapter: String,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    pub source: WorkerChoiceSource,
}

/// `storedTaskWorker`: the ticket's own choice, when it has one.
pub fn stored_task_worker(row: &Map<String, Value>) -> Option<WorkerChoice> {
    let adapter = trimmed(row, "worker_adapter")?;
    Some(WorkerChoice { adapter, model: trimmed(row, "worker_model"), profile_id: trimmed(row, "worker_profile_id"), source: WorkerChoiceSource::Task })
}

/// `taskWorkerRequest` without a request: the ticket's choice, else the project worker default.
pub fn task_worker_request(row: Option<&Map<String, Value>>, settings: &PlanningSettings) -> Option<WorkerChoice> {
    if let Some(stored) = row.and_then(stored_task_worker) {
        return Some(stored);
    }
    let project = project_worker_default(settings);
    project.adapter.map(|adapter| WorkerChoice { adapter, model: project.model, profile_id: project.profile_id, source: WorkerChoiceSource::Project })
}

/// The ticket's choice as the board reads it; `row` is the ticket row.
pub fn task_worker_view(row: &Map<String, Value>, settings: &PlanningSettings, policy: &ProjectHarnessPolicy, fleet: &TaskWorkerAvailability) -> ProjectTaskWorkerChoice {
    let project = project_worker_default(settings);
    let Some(adapter) = trimmed(row, "worker_adapter") else {
        return ProjectTaskWorkerChoice {
            explicit: false,
            adapter: project.adapter.clone(),
            model: project.model.clone(),
            profile_id: project.profile_id.clone(),
            label: format!("Project default · {}", project.label),
            blocking: None,
            project,
        };
    };
    let model = trimmed(row, "worker_model");
    let profile_id = trimmed(row, "worker_profile_id");
    ProjectTaskWorkerChoice {
        explicit: true,
        blocking: worker_choice_problem(&adapter, model.as_deref(), profile_id.as_deref(), policy, fleet),
        label: worker_label(Some(&adapter), model.as_deref()),
        adapter: Some(adapter),
        model,
        profile_id,
        project,
    }
}
