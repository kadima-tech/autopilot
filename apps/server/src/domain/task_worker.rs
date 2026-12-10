//! One ticket's worker harness/account/model choice as the board shows it,
//! what a run start routes to (`storedTaskWorker`, `taskWorkerRequest`), and
//! the harness a workflow step's agent turn is queued on.

use autopilot_contracts::harnesses::harness_definition;
use autopilot_contracts::js;
use autopilot_contracts::planning::PlanningSettings;
use autopilot_contracts::schema::{parse, parse_opt};
use autopilot_contracts::views::{ProjectHarnessPolicy, ProjectTaskWorkerChoice, ProjectTaskWorkerDefault};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::accounts;
use crate::domain::harness_resolver::{
    account_not_configured, account_required, harness_availability, resolve_workstream_harness, HarnessAccounts, HarnessAvailability,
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
    /// The saved harness fallback order, else the harnesses' own: the order automatic choices and fallbacks follow.
    pub fallback_order: Vec<String>,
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
    let fallback_order = crate::domain::app_settings::load_app_settings(db).await?.harness_fallback_order.unwrap_or_else(autopilot_contracts::harnesses::harness_fallback_order);
    Ok(TaskWorkerAvailability { availability: harness_availability(&runtimes, &accounts), accounts, fallback_order })
}

/// What an explicit worker choice runs on: the adapter and model, and with the
/// project's harness fallback on, why the chosen harness was skipped.
pub struct CheckedWorker {
    pub adapter: String,
    pub model: String,
    pub fell_back: Option<String>,
}

/// `checkWorkerChoice`: an explicit choice checked through the run start's
/// resolver. `Ok` is what it runs on; `Err` the sentence naming the missing
/// piece. A fallback runs on the project's account for its own harness.
pub fn check_worker_choice(
    adapter: &str,
    model: Option<&str>,
    profile_id: Option<&str>,
    policy: &ProjectHarnessPolicy,
    fleet: &TaskWorkerAvailability,
) -> Result<CheckedWorker, String> {
    let resolved =
        resolve_workstream_harness(policy, Some(adapter), model, &fleet.availability, &fleet.fallback_order)?;
    if resolved.adapter != "scripted" {
        let ran_on = resolved.adapter.as_str();
        let configured = fleet
            .accounts
            .get(ran_on)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if configured.is_empty() {
            return Err(account_required(ran_on));
        }
        if profile_id.is_some_and(|profile| {
            resolved.fell_back.is_none() && !configured.iter().any(|id| id == profile)
        }) {
            return Err(account_not_configured(ran_on));
        }
    }
    Ok(CheckedWorker {
        adapter: resolved.adapter,
        model: resolved.model,
        fell_back: resolved.fell_back,
    })
}

/// Whether an explicit choice can run now; the sentence naming the missing piece when it cannot.
fn worker_choice_problem(
    adapter: &str,
    model: Option<&str>,
    profile_id: Option<&str>,
    policy: &ProjectHarnessPolicy,
    fleet: &TaskWorkerAvailability,
) -> Option<String> {
    // The board names what is wrong with the chosen harness itself; with the project's
    // fallback on, the run still starts, on another harness, and says so then.
    let own = ProjectHarnessPolicy {
        harness_fallback: false,
        ..policy.clone()
    };
    check_worker_choice(adapter, model, profile_id, &own, fleet).err()
}

/// The harness a workflow step's agent turn is queued on.
pub struct NodeTurnHarness {
    pub adapter: String,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    /// Why the chosen harness was skipped, when the project's harness fallback ran the step elsewhere.
    pub fell_back: Option<String>,
}

/// The step's own choice from the workflow screen, else the
/// project worker default, checked as a ticket's worker choice is. A harness
/// that cannot run is the sentence the step reports (`step` names it, such as
/// "Discovery"), never a quiet switch to another harness. Chosen acting as
/// the project's profile, from its own accounts and defaults.
pub async fn node_turn_harness(db: &PgPool, project_id: &str, node: Option<&autopilot_contracts::project_workflow::ProjectWorkflowNode>, step: &str) -> anyhow::Result<Result<NodeTurnHarness, String>> {
    crate::profile_scope::for_owner(db, project_id, node_turn_harness_as_owner(db, project_id, node, step)).await?
}

async fn node_turn_harness_as_owner(db: &PgPool, project_id: &str, node: Option<&autopilot_contracts::project_workflow::ProjectWorkflowNode>, step: &str) -> anyhow::Result<Result<NodeTurnHarness, String>> {
    use autopilot_contracts::node_harness::{node_harness_choice, node_harness_missing, NodeHarnessSource};
    let configuration: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let Some(configuration) = configuration else { return Ok(Err(format!("{step} cannot find this project."))) };
    let configuration = configuration.map(|stored| crate::db::stored_json(&stored)).unwrap_or(Value::Null);
    let policy = autopilot_contracts::views::project_harness_policy(&Value::Object(crate::domain::app_settings::effective_configuration(db, &configuration).await?));
    let Some(choice) = node_harness_choice(node.and_then(|node| node.harness.as_ref()), &configuration, &policy) else { return Ok(Err(node_harness_missing(step))) };
    let fleet = task_worker_availability(db).await?;
    match check_worker_choice(&choice.adapter, choice.model.as_deref(), choice.profile_id.as_deref(), &policy, &fleet) {
        Err(error) => {
            let whose = if choice.source == NodeHarnessSource::Node { format!("{step}'s harness") } else { format!("The project worker default {step} uses") };
            Ok(Err(format!("{whose} cannot run: {error}")))
        }
        Ok(CheckedWorker {
            adapter,
            model,
            fell_back,
        }) => {
            let own = choice.profile_id.clone().filter(|_| fell_back.is_none());
            let profile_id = own.or_else(|| policy.harness_accounts.get(&adapter).cloned());
            Ok(Ok(NodeTurnHarness {
                adapter,
                model: Some(model).filter(|model| !model.is_empty()),
                profile_id,
                fell_back,
            }))
        }
    }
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
