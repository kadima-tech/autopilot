use std::collections::HashSet;
use std::sync::{LazyLock, Mutex as StdMutex};

use anyhow::{anyhow, Result};
use autopilot_contracts::applications::APPLICATION_NAME_MAX;
use autopilot_contracts::commands::{parse_command, CommandInput};
use autopilot_contracts::delegations::DelegationKind;
use autopilot_contracts::discovery::with_user_constraints;
use autopilot_contracts::js;
use autopilot_contracts::needs::parse_needs;
use autopilot_contracts::planning::{with_design_decision, DesignDecision, PlanningActionInput, PlanningAutonomy, PlanningSettings};
use autopilot_contracts::project_mcps::{project_mcp_problem, ProjectMcpFields, PROJECT_MCP_NAME_MAX};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use tokio::sync::Mutex;

use crate::db::{node_row, stored_json, stored_object};
use crate::domain::agent_threads::{Asker, Investigation};
use crate::domain::commands::{answer, refused};
use crate::domain::delegations::{DelegatedBy, NewDelegation};
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::planning::{self, ALREADY_STARTED, SUPERSEDED_BY_NEWER};
use crate::domain::planning_turns::{self, Conversation};
use crate::domain::tasks::{create_task_from, Origin};
use crate::domain::task_worker::{planning_settings_from, stored_task_worker};
use crate::domain::worker_hub::WorkerHub;
use crate::domain::{agent_threads, applications, board_start, delegations, discovery, mcp_access, note_refinement, planning_playbook, project_mcps, project_tasks, wakes};

pub const PENDING_APPROVAL_MESSAGE: &str = "Waiting for human approval; no change applied. The user approves or dismisses it on the proposal card in this conversation; tell them to use that card, not a side panel or Decisions tab.";
pub const TASK_NOT_IN_PROJECT: &str = "Task does not belong to this project. Use the ticket's id or tracker identifier from the planning context.";
const AGENT_THREAD_NEEDS_APPROVAL: &str = "This action needs the user's approval under this project's autonomy setting, and nobody sees proposal cards in an agent-to-agent thread, so it was not recorded. Say in your reply what you would do and why; the user can ask you for it in your conversation with them.";
const STALE_TASK: &str = "This task changed after the proposal. Ask the PM to refresh its plan before applying it.";
const WORKER_CHOICE_NEEDS_ADAPTER: &str =
    "Name the harness too: a model or account (profileId) needs its adapter from context.harnesses. Leave all three out to use the default.";
const LIVE_RUN_STATUSES: &str = "('queued','leased','running','recovering')";
const STOPPABLE_RUN_STATUSES: &str = "('queued','leased','running','recovering','pending_approval')";
const RETRYABLE_RUN_STATUSES: [&str; 4] = ["failed", "cancelled", "stalled", "paused"];
const FINISHED_WORKSTREAM_NOTE: &str = "Autopilot: this workstream is finished and its change is merged. Answer this from the work you already did. Do not change files, commit or open a change request here; new work gets a new workstream.";

static APPLYING: Mutex<()> = Mutex::const_new(());
pub(crate) static PROPOSING: Mutex<()> = Mutex::const_new(());
static BUSY: LazyLock<StdMutex<HashSet<String>>> = LazyLock::new(|| StdMutex::new(HashSet::new()));

pub struct Planning<'a> {
    pub hub: &'a WorkerHub,
    pub reach: Reach<'a>,
}

impl<'a> Planning<'a> {
    pub fn new(hub: &'a WorkerHub) -> Result<Planning<'a>> {
        let context = planning_turns::context_of(hub)?;
        Ok(Planning { hub, reach: Reach { db: hub.db(), data_dir: &context.data_dir, host: &context.plugin_host, hub: Some(hub) } })
    }

    pub fn db(&self) -> &'a PgPool {
        self.reach.db
    }
}

pub fn thrown(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::msg(message.into())
}

pub struct Turn {
    pub id: String,
    pub project_id: String,
    pub conversation_id: String,
    pub adapter: Option<String>,
    pub model: Option<String>,
}


pub async fn settings(db: &PgPool, project_id: &str) -> Result<PlanningSettings> {
    let configuration: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id=$1").bind(project_id).fetch_optional(db).await?;
    let Some(configuration) = configuration else { return Err(thrown("Project not found")) };
    Ok(planning_settings_from(&configuration.map(|value| stored_json(&value)).unwrap_or(Value::Null)))
}

pub async fn conversation(db: &PgPool, id: &str) -> Result<Conversation> {
    planning_turns::conversation(db, id).await.map_err(|_| thrown("Conversation not found"))
}

pub async fn event(db: &PgPool, c: &Conversation, turn_id: Option<&str>, kind: &str, payload: Value) -> Result<()> {
    planning_turns::event(db, c.surface(), &c.id, turn_id, kind, payload).await
}

pub async fn changed(db: &PgPool, project_id: &str, conversation_id: &str) -> Result<()> {
    planning_turns::changed(db, project_id, conversation_id).await
}

pub async fn task_in_project(db: &PgPool, id: &str, project_id: &str) -> Result<Map<String, Value>> {
    project_tasks::find_project_task_row(db, project_id, id).await?.ok_or_else(|| thrown(TASK_NOT_IN_PROJECT))
}

fn text(row: &Map<String, Value>, key: &str) -> String {
    js::to_string(row.get(key)).unwrap_or_default()
}

fn kind_of(action: &Map<String, Value>) -> &str {
    action.get("kind").and_then(Value::as_str).unwrap_or_default()
}

fn is_workstream_action(kind: &str) -> bool {
    matches!(
        kind,
        "archive_workstream" | "unarchive_workstream" | "stop_workstream" | "retry_workstream" | "fork_workstream" | "fix_workstream_conflicts" | "message_workstream"
    )
}

fn starts_worker(kind: &str) -> bool {
    matches!(kind, "retry_workstream" | "fork_workstream" | "fix_workstream_conflicts" | "start_investigation")
}

fn is_repository_action(kind: &str) -> bool {
    kind == "add_repository" || kind == "create_repository"
}

fn application_needs_approval(action: &Map<String, Value>) -> bool {
    kind_of(action) == "save_application" && (action.contains_key("repoId") || action.get("remove") == Some(&Value::Bool(true)))
}

fn playbook_needs_approval(action: &Map<String, Value>) -> bool {
    kind_of(action) == "save_playbook" && action.get("overwrites").and_then(Value::as_array).is_some_and(|fields| !fields.is_empty())
}

fn applies_itself(action: &Map<String, Value>, autonomy: PlanningAutonomy) -> bool {
    let kind = kind_of(action);
    if kind == "delegate" {
        return autonomy == PlanningAutonomy::Delegate;
    }
    !is_repository_action(kind)
        && !application_needs_approval(action)
        && !playbook_needs_approval(action)
        && (autonomy == PlanningAutonomy::Delegate || (autonomy == PlanningAutonomy::Board && !starts_worker(kind)))
}

const REPEATED_FAILURES: i64 = 3;

/// Whether work a woken turn would start waits for the user after all: what this chat delegated keeps failing, or the
/// run stopped at a limit only the user can lift.
async fn needs_the_user(db: &PgPool, turn_id: &str, chat_id: &str, action: &Map<String, Value>) -> Result<bool> {
    if !starts_worker(kind_of(action)) && !matches!(kind_of(action), "delegate" | "message_workstream") {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "select exists (select 1 from chat_turns where id = $1 and data->>'continuation' in ($4, $5)) and (
           (select r.status = 'paused' from runs r where r.workstream_id = $3 order by r.created_at desc limit 1) is true
           or (select count(*) = $6 and bool_and(last.outcome in ('failed','stalled','out_of_rounds')) from (
                 select outcome from agent_reports
                  where chat_id = $2 and created_at > coalesce((select max(created_at) from events where chat_id = $2 and type = 'user.message'), '-infinity')
                  order by created_at desc, delegation_id limit $6) last))",
    )
    .bind(turn_id)
    .bind(chat_id)
    .bind(action.get("workstreamId").and_then(Value::as_str))
    .bind(wakes::REPORTS)
    .bind(wakes::REPLIES)
    .bind(REPEATED_FAILURES)
    .fetch_one(db)
    .await?)
}

async fn task_has_active_work(db: &PgPool, task_id: &str) -> Result<bool> {
    let found: Option<String> = sqlx::query_scalar(&format!(
        "select id from workstreams where project_task_id=$1 and archived=false and status in ({}) limit 1",
        planning::active_workstream_sql()
    ))
    .bind(task_id)
    .fetch_optional(db)
    .await?;
    Ok(found.is_some())
}

async fn supersede_task_delegates(db: &PgPool, task_id: &str, reason: &str, superseded_by: Option<&str>) -> Result<()> {
    let ids: Vec<String> = sqlx::query_scalar("select id from planning_actions where status='pending' and action->>'kind'='delegate' and action->>'taskId'=$1")
        .bind(task_id)
        .fetch_all(db)
        .await?;
    for id in ids {
        planning::supersede_action(db, &id, reason, superseded_by).await?;
    }
    Ok(())
}

fn action_not_live(status: &str, result: Option<&Value>) -> anyhow::Error {
    if let Some(message) = result.map(stored_json).as_ref().and_then(|result| result.get("error")).and_then(Value::as_str).filter(|message| !js::trim(message).is_empty()) {
        return thrown(message);
    }
    thrown(match status {
        "applying" => "This action is already being applied.",
        "applied" => "This worker-start proposal was already applied, so it cannot start another worker.",
        "dismissed" => "This proposal was dismissed and can no longer be approved.",
        "failed" => "This proposal could not be applied; prepare a new action.",
        _ => "This proposal is no longer live; refresh the decision panel.",
    })
}

async fn workstream_action_target(db: &PgPool, action: &Map<String, Value>, project_id: &str) -> Result<(Map<String, Value>, String)> {
    let kind = kind_of(action);
    let row = sqlx::query("select id,title,archived,status from workstreams where id=$1 and project_id=$2")
        .bind(text(action, "workstreamId"))
        .bind(project_id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| thrown("Workstream does not belong to this project"))?;
    let ws = node_row(&row);
    let archived = ws.get("archived") == Some(&Value::Bool(true));
    if kind == "unarchive_workstream" {
        if !archived {
            return Err(thrown("This workstream is not archived."));
        }
        return Ok((ws, String::new()));
    }
    let ws = match archived {
        true if kind == "message_workstream" => match crate::domain::ticket_history::live_successor(db, &text(&ws, "id")).await? {
            Some(successor) => {
                let row = sqlx::query("select id,title,archived,status from workstreams where id=$1").bind(&successor).fetch_one(db).await?;
                node_row(&row)
            }
            None => return Err(thrown("This workstream is already archived.")),
        },
        true => return Err(thrown("This workstream is already archived.")),
        false => ws,
    };
    let id = text(&ws, "id");
    if kind == "stop_workstream" {
        let run: Option<String> = sqlx::query_scalar(&format!("select id from runs where workstream_id=$1 and status in {STOPPABLE_RUN_STATUSES} order by created_at desc limit 1"))
            .bind(&id)
            .fetch_optional(db)
            .await?;
        return run.map(|run| (ws, run)).ok_or_else(|| thrown("This workstream has no run in progress to stop."));
    }
    if kind != "message_workstream" {
        let live: Option<i32> =
            sqlx::query_scalar(&format!("select 1 from runs where workstream_id=$1 and status in {LIVE_RUN_STATUSES} limit 1")).bind(&id).fetch_optional(db).await?;
        if live.is_some() {
            return Err(thrown("This workstream has a run in progress. Let it finish or stop it first."));
        }
    }
    if kind == "retry_workstream" {
        let run: Option<(String, String)> =
            sqlx::query_as("select id,status from runs where workstream_id=$1 order by created_at desc limit 1").bind(&id).fetch_optional(db).await?;
        return match run {
            Some((run, status)) if RETRYABLE_RUN_STATUSES.contains(&status.as_str()) => Ok((ws, run)),
            Some((_, status)) => Err(thrown(format!(
                "The workstream's latest run is {}, so there is nothing to retry. Send it a message to continue instead.",
                status.replace('_', " ")
            ))),
            None => Err(thrown("This workstream has no run to retry.")),
        };
    }
    Ok((ws, String::new()))
}

pub enum RepoChoice {
    Chosen(Option<String>),
    Ambiguous(Vec<(String, String)>),
    Unknown(Vec<(String, String)>),
}

pub async fn repo_choice(db: &PgPool, project_id: &str, requested: Option<&str>) -> Result<RepoChoice> {
    let repos: Vec<(String, String)> =
        sqlx::query_as("select id,name from repos where project_id=$1 order by sort_order asc, created_at asc").bind(project_id).fetch_all(db).await?;
    let wanted = requested.map(js::trim).filter(|wanted| !wanted.is_empty());
    let Some(wanted) = wanted else {
        return Ok(if repos.len() > 1 { RepoChoice::Ambiguous(repos) } else { RepoChoice::Chosen(None) });
    };
    let found = repos.iter().find(|(id, _)| id == wanted).or_else(|| repos.iter().find(|(_, name)| name.to_lowercase() == wanted.to_lowercase())).map(|(id, _)| id.clone());
    Ok(match found {
        Some(id) => RepoChoice::Chosen(Some(id)),
        None => RepoChoice::Unknown(repos),
    })
}

fn named(repos: &[(String, String)]) -> String {
    repos.iter().map(|(id, name)| format!("{name} ({id})")).collect::<Vec<_>>().join(", ")
}

async fn delegation_repo(db: &PgPool, project_id: &str, requested: Option<&str>, task_id: &str) -> Result<Option<String>> {
    let requested = match requested.filter(|requested| !js::trim(requested).is_empty()) {
        Some(requested) => Some(requested.to_string()),
        None => applications::ticket_application_repo(db, task_id).await?,
    };
    match repo_choice(db, project_id, requested.as_deref()).await? {
        RepoChoice::Chosen(repo) => Ok(repo),
        RepoChoice::Ambiguous(repos) => Err(thrown(format!("This project has {} repositories. Set repoId to the one this work belongs in: {}.", repos.len(), named(&repos)))),
        RepoChoice::Unknown(repos) => Err(thrown(format!("Repository does not belong to this project. Choose one of: {}.", named(&repos)))),
    }
}

async fn require_application(db: &PgPool, project_id: &str, application_id: &str) -> Result<autopilot_contracts::applications::ProjectApplication> {
    if let Some(found) = applications::project_application_of(db, project_id, application_id).await? {
        return Ok(found);
    }
    let known = applications::project_applications_of(db, project_id).await?.iter().map(|app| format!("{} ({})", app.name, app.id)).collect::<Vec<_>>().join(", ");
    Err(thrown(format!(
        "\"{application_id}\" is not one of this project's applications.{}",
        if known.is_empty() { " The project has none yet: propose save_application to add one.".to_string() } else { format!(" Choose one of: {known}.") }
    )))
}

async fn resolve_application_proposal(db: &PgPool, project_id: &str, action: &mut Map<String, Value>) -> Result<()> {
    let application_id = action.get("applicationId").and_then(Value::as_str).map(str::to_string);
    let name = action.get("name").and_then(Value::as_str).map(str::to_string);
    if application_id.is_none() && name.is_none() {
        return Err(thrown("Name the new application, or give the applicationId of the one to change."));
    }
    if application_id.is_none() && action.get("remove") == Some(&Value::Bool(true)) {
        return Err(thrown("Give the applicationId of the application to remove."));
    }
    let existing = match &application_id {
        Some(id) => Some(require_application(db, project_id, id).await?),
        None => None,
    };
    let mut repo_name = None;
    if let Some(repo) = action.get("repoId").and_then(Value::as_str).map(str::to_string) {
        let chosen = match repo_choice(db, project_id, Some(&repo)).await? {
            RepoChoice::Chosen(Some(id)) => id,
            choice => {
                let choices = match choice {
                    RepoChoice::Unknown(repos) | RepoChoice::Ambiguous(repos) => named(&repos),
                    RepoChoice::Chosen(_) => String::new(),
                };
                return Err(thrown(format!(
                    "That repository is not linked to this project.{} To use a new one, propose add_repository or create_repository first, then link it once it is approved.",
                    if choices.is_empty() { String::new() } else { format!(" Choose one of: {choices}.") }
                )));
            }
        };
        let stored: Option<String> = sqlx::query_scalar("select name from repos where id=$1").bind(&chosen).fetch_optional(db).await?;
        repo_name = Some(stored.unwrap_or_else(|| chosen.clone()));
        action.insert("repoId".into(), json!(chosen));
    }
    let application_name = name.or(existing.map(|app| app.name)).unwrap_or_default();
    action.insert("applicationName".into(), json!(js::truncate(&application_name, APPLICATION_NAME_MAX)));
    if let Some(repo_name) = repo_name {
        action.insert("repoName".into(), json!(js::truncate(&repo_name, 200)));
    }
    Ok(())
}

fn require_repository_forge(p: &Planning<'_>, forge: &str) -> Result<()> {
    if p.reach.host.creates_repositories(forge) {
        Ok(())
    } else {
        Err(thrown(format!("The forge \"{forge}\" cannot list or create repositories here.")))
    }
}

pub(crate) async fn resolve_repository_proposal(p: &Planning<'_>, project_id: &str, forge: &str, full_name: &str) -> Result<Map<String, Value>> {
    require_repository_forge(p, forge)?;
    let found = p.reach.host.forge_call(forge, "repositories.list", json!([project_id, full_name])).await.map_err(|err| thrown(err.message))?;
    let lower = full_name.to_lowercase();
    let matched = found
        .get("repositories")
        .and_then(Value::as_array)
        .and_then(|repos| repos.iter().find(|repo| repo.get("fullName").and_then(Value::as_str).is_some_and(|name| name.to_lowercase() == lower)))
        .ok_or_else(|| thrown(format!("{full_name} is not among the repositories the connected account can reach. Search again and propose one of the results.")))?;
    let mut action = Map::new();
    action.insert("kind".into(), json!("add_repository"));
    action.insert("forge".into(), json!(forge));
    for key in ["fullName", "name", "remoteUrl"] {
        action.insert(key.into(), matched.get(key).cloned().unwrap_or(Value::Null));
    }
    if let Some(branch) = matched.get("defaultBranch").filter(|branch| js::truthy(Some(branch))) {
        action.insert("defaultBranch".into(), branch.clone());
    }
    action.insert("visibility".into(), json!(if js::truthy(matched.get("private")) { "private" } else { "public" }));
    Ok(action)
}

async fn create_and_link_repository(p: &Planning<'_>, project_id: &str, action: &Map<String, Value>, actor: &str) -> Result<Value> {
    require_repository_forge(p, &text(action, "forge"))?;
    let mut input = Map::new();
    for key in ["owner", "name", "visibility", "description"] {
        if let Some(value) = action.get(key) {
            input.insert(key.into(), value.clone());
        }
    }
    let created = match p.reach.host.forge_call(&text(action, "forge"), "repositories.create", json!([input])).await {
        Ok(created) => created,
        Err(err) => return Ok(json!({ "ok": false, "error": format!("The repository was not created: {}", err.message) })),
    };
    let mut payload = Map::new();
    payload.insert("projectId".into(), json!(project_id));
    payload.insert("name".into(), created.get("name").cloned().unwrap_or(Value::Null));
    payload.insert("remoteUrl".into(), created.get("remoteUrl").cloned().unwrap_or(Value::Null));
    if let Some(branch) = created.get("defaultBranch").filter(|branch| !branch.is_null()) {
        payload.insert("defaultBranch".into(), branch.clone());
    }
    let linked = board_start::execute_command(&p.reach, "project.addRepository", Value::Object(payload), actor).await?;
    if linked["ok"] == Value::Bool(true) {
        let mut result = linked.get("result").and_then(Value::as_object).cloned().unwrap_or_default();
        result.insert("created".into(), created);
        return Ok(json!({ "ok": true, "result": result }));
    }
    Ok(json!({
        "ok": false,
        "error": format!(
            "Created {} ({}), but linking it to the project failed: {}. Propose linking it as an existing repository.",
            text(created.as_object().unwrap_or(&Map::new()), "fullName"),
            text(created.as_object().unwrap_or(&Map::new()), "remoteUrl"),
            js::to_string(linked.get("error")).unwrap_or_else(|| "undefined".into())
        ),
        "created": created,
    }))
}


pub async fn propose(p: &Planning<'_>, t: &Turn, c: &Conversation, request_key: String, reason: String, action: PlanningActionInput) -> Result<Value> {
    let db = p.db();
    let mut request_key = request_key;
    let mut action = serde_json::to_value(&action)?.as_object().cloned().unwrap_or_default();
    let kind = kind_of(&action).to_string();
    let repository = is_repository_action(&kind);
    let existing = sqlx::query("select id,status,result from planning_actions where conversation_id=$1 and request_key=$2")
        .bind(&c.id)
        .bind(&request_key)
        .fetch_optional(db)
        .await?
        .map(|row| node_row(&row));
    if let Some(existing) = existing {
        let status = text(&existing, "status");
        if !(repository && status != "pending" && status != "applying") {
            return Ok(json!({ "ok": true, "result": existing }));
        }
        request_key = format!("{request_key}#{}", new_id("retry"));
    }
    if kind == "add_repository" {
        action = resolve_repository_proposal(p, &t.project_id, &text(&action, "forge"), &text(&action, "fullName")).await?;
    }
    if kind == "create_repository" {
        require_repository_forge(p, &text(&action, "forge"))?;
    }
    if is_workstream_action(&kind) {
        let (ws, _) = workstream_action_target(db, &action, &t.project_id).await?;
        let id = text(&ws, "id");
        let title = match ws.get("title").filter(|title| !title.is_null()) {
            Some(title) => js::to_string(Some(title)).unwrap_or_default(),
            None => id.clone(),
        };
        action.insert("workstreamId".into(), json!(id));
        action.insert("workstreamTitle".into(), json!(js::truncate(&title, 300)));
    }
    let mut task = None;
    if action.contains_key("taskId") {
        let found = task_in_project(db, &text(&action, "taskId"), &t.project_id).await?;
        action.insert("taskId".into(), json!(text(&found, "id")));
        task = Some(found);
    }
    if kind == "decide_discovery" {
        let row = task.as_ref().expect("a discovery decision names its task");
        let split = action.get("decision").and_then(Value::as_str) == Some("split");
        if let Some(blocked) = crate::domain::discovery_decisions::decision_block(discovery::discovery_from_row(row).as_ref(), split) {
            return Err(thrown(blocked));
        }
        let packages = action.get("packages").and_then(Value::as_array).map_or(0, Vec::len);
        if split && packages > 0 && packages < 2 {
            return Err(thrown("A split needs at least two work packages."));
        }
        let title = match row.get("title").filter(|title| !title.is_null()) {
            Some(title) => js::to_string(Some(title)).unwrap_or_default(),
            None => text(row, "id"),
        };
        action.insert("taskTitle".into(), json!(js::truncate(&title, 300)));
    }
    if kind == "delegate" {
        let task_id = text(task.as_ref().expect("a delegation names its task"), "id");
        match delegation_repo(db, &t.project_id, action.get("repoId").and_then(Value::as_str), &task_id).await? {
            Some(repo) => action.insert("repoId".into(), json!(repo)),
            None => action.remove("repoId"),
        };
    }
    if (kind == "delegate" || kind == "start_investigation") && names_choice_without_adapter(&action) {
        return Err(thrown(WORKER_CHOICE_NEEDS_ADAPTER));
    }
    if kind == "start_investigation" {
        let title = match action.get("title").and_then(Value::as_str).filter(|title| !title.is_empty()) {
            Some(title) => title.to_string(),
            None => js::truncate(js::trim(&text(&action, "question")), 80),
        };
        action.insert("title".into(), json!(title));
        action.remove("runtimeId");
        if let Some(computer) = action.get("computer").and_then(Value::as_str).map(str::trim).filter(|computer| !computer.is_empty()).map(str::to_string) {
            let found: Vec<(String, String)> = sqlx::query_as("select id, name from runtimes where id = $1 or lower(name) = lower($1) order by (id = $1) desc")
                .bind(&computer)
                .fetch_all(db)
                .await?;
            let Some((id, name)) = found.into_iter().next() else {
                let known: Vec<String> = sqlx::query_scalar("select name from runtimes order by name").fetch_all(db).await?;
                return Err(thrown(format!("No computer is called \"{computer}\". Choose one of: {}.", known.join(", "))));
            };
            action.insert("computer".into(), json!(name));
            action.insert("runtimeId".into(), json!(id));
        } else {
            action.remove("computer");
        }
    }
    if kind == "save_application" {
        resolve_application_proposal(db, &t.project_id, &mut action).await?;
    }
    if kind == "save_playbook" {
        let (overwrites, replaced) = planning_playbook::overwrites(db, &t.project_id, &action).await?;
        action.insert("overwrites".into(), json!(overwrites));
        action.insert("replaced".into(), json!(replaced));
    }
    if kind == "save_mcp" {
        let fields: ProjectMcpFields = serde_json::from_value(Value::Object(action.clone()))?;
        if let Some(problem) = project_mcp_problem(&fields) {
            return Err(thrown(problem));
        }
        let stored = match action.get("mcpId").and_then(Value::as_str) {
            Some(mcp_id) => project_mcps::load_project_mcp(&mut *db.acquire().await?, &t.project_id, mcp_id)
                .await?
                .map(|server| server.access)
                .ok_or_else(|| thrown("That MCP server is not one of this project's. Use an id from context.project.mcps."))?,
            None => Vec::new(),
        };
        if let Some(problem) = project_mcps::access_problem(&fields.access, &stored) {
            return Err(thrown(problem));
        }
    }
    if kind == "remove_mcp" {
        let mcp = project_mcps::load_project_mcp(&mut *db.acquire().await?, &t.project_id, &text(&action, "mcpId"))
            .await?
            .ok_or_else(|| thrown("That MCP server is not one of this project's. Use an id from context.project.mcps."))?;
        action.insert("mcpName".into(), json!(js::truncate(&mcp.name, PROJECT_MCP_NAME_MAX)));
    }
    if let Some(needs) = action.get("needs").and_then(Value::as_array) {
        parse_needs(needs.iter().filter_map(Value::as_str)).map_err(thrown)?;
    }
    if kind == "create_task" || kind == "update_task" {
        if let Some(application) = action.get("applicationId").and_then(Value::as_str) {
            require_application(db, &t.project_id, application).await?;
        }
    }
    let automatic = applies_itself(&action, settings(db, &t.project_id).await?.autonomy) && !needs_the_user(db, &t.id, &c.id, &action).await?;
    if c.kind() == "agent" && !automatic {
        return Err(thrown(AGENT_THREAD_NEEDS_APPROVAL));
    }
    if kind == "delegate" {
        let task = task.expect("a delegation names its task");
        return propose_delegation(p, t, c, &request_key, &reason, action, &task, automatic).await;
    }
    let action_id = new_id("paction");
    let task_id = task.as_ref().map(|task| text(task, "id"));
    sqlx::query(
        "insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason,expected_updated_at,project_task_id,decided_by)
         values($1,$2,$3,$4,$5::jsonb,$6,(select updated_at from project_tasks where id=$7),$7,$8)",
    )
    .bind(&action_id)
    .bind(&c.id)
    .bind(&t.id)
    .bind(&request_key)
    .bind(Value::Object(action.clone()))
    .bind(&reason)
    .bind(&task_id)
    .bind(automatic.then(|| pm_actor(&c.id)))
    .execute(db)
    .await?;
    event(db, c, Some(&t.id), "action.proposed", json!({ "actionId": action_id, "reason": reason, "action": action })).await?;
    let outcome = if automatic { Some(apply_action(p, &action_id, &pm_actor(&c.id)).await?) } else { None };
    if !automatic {
        event(db, c, Some(&t.id), "panel.focus", json!({ "panel": "decision", "actionId": action_id, "reason": reason })).await?;
    }
    changed(db, &t.project_id, &c.id).await?;
    Ok(proposal_answer(&action_id, automatic, outcome))
}

fn proposal_answer(action_id: &str, automatic: bool, outcome: Option<Value>) -> Value {
    let status = if !automatic {
        "pending"
    } else if outcome.as_ref().is_some_and(|outcome| outcome["ok"] == Value::Bool(true)) {
        "applied"
    } else {
        "failed"
    };
    json!({
        "ok": true,
        "result": {
            "actionId": action_id,
            "status": status,
            "outcome": outcome,
            "message": if automatic { "Action result is in outcome." } else { PENDING_APPROVAL_MESSAGE },
        }
    })
}

#[expect(clippy::too_many_arguments, reason = "each argument is a distinct part of the delegation record")]
async fn propose_delegation(p: &Planning<'_>, t: &Turn, c: &Conversation, request_key: &str, reason: &str, action: Map<String, Value>, task: &Map<String, Value>, automatic: bool) -> Result<Value> {
    let _one = PROPOSING.lock().await;
    let db = p.db();
    let existing = sqlx::query("select id,status,result from planning_actions where conversation_id=$1 and request_key=$2")
        .bind(&c.id)
        .bind(request_key)
        .fetch_optional(db)
        .await?;
    if let Some(existing) = existing {
        return Ok(json!({ "ok": true, "result": node_row(&existing) }));
    }
    planning::reconcile_delegations(db, &t.project_id).await?;
    let task_id = text(task, "id");
    if task_has_active_work(db, &task_id).await? {
        return Err(thrown(ALREADY_STARTED));
    }
    let action_id = new_id("paction");
    supersede_task_delegates(db, &task_id, SUPERSEDED_BY_NEWER, None).await?;
    sqlx::query(
        "insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason,expected_updated_at,project_task_id,decided_by)
         values($1,$2,$3,$4,$5::jsonb,$6,(select updated_at from project_tasks where id=$7),$7,$8)",
    )
    .bind(&action_id)
    .bind(&c.id)
    .bind(&t.id)
    .bind(request_key)
    .bind(Value::Object(action.clone()))
    .bind(reason)
    .bind(&task_id)
    .bind(automatic.then(|| pm_actor(&c.id)))
    .execute(db)
    .await?;
    event(db, c, Some(&t.id), "action.proposed", json!({ "actionId": action_id, "reason": reason, "action": action })).await?;
    let mut outcome = None;
    if automatic {
        outcome = Some(match apply_action(p, &action_id, &pm_actor(&c.id)).await {
            Ok(outcome) => outcome,
            Err(err) => json!({ "ok": false, "error": fail_unstarted_delegation(db, c, Some(&t.id), &action_id, &action, reason, &err, None).await? }),
        });
    } else {
        event(db, c, Some(&t.id), "panel.focus", json!({ "panel": "decision", "actionId": action_id, "reason": reason })).await?;
    }
    changed(db, &t.project_id, &c.id).await?;
    Ok(proposal_answer(&action_id, automatic, outcome))
}

#[expect(clippy::too_many_arguments, reason = "each argument is a distinct part of the failed delegation record")]
async fn fail_unstarted_delegation(
    db: &PgPool,
    c: &Conversation,
    turn_id: Option<&str>,
    action_id: &str,
    action: &Map<String, Value>,
    reason: &str,
    err: &anyhow::Error,
    actor: Option<Value>,
) -> Result<String> {
    let message = err.to_string();
    sqlx::query("update planning_actions set status='failed',result=$2::jsonb where id=$1 and status='pending'")
        .bind(action_id)
        .bind(json!({ "ok": false, "error": message }))
        .execute(db)
        .await?;
    let mut payload = json!({ "actionId": action_id, "action": action, "reason": reason, "ok": false, "error": message });
    if let Some(actor) = actor {
        payload["actor"] = actor;
    }
    event(db, c, turn_id, "action.result", payload).await?;
    changed(db, &c.project_id, &c.id).await?;
    Ok(message)
}

pub struct ExternalWork<'a> {
    pub project_id: &'a str,
    pub client_id: &'a str,
    pub client_name: &'a str,
    pub task_id: &'a str,
    pub objective: &'a str,
    pub risk: &'a str,
    pub reason: &'a str,
    pub request_key: &'a str,
}

async fn external_conversation(db: &PgPool, project_id: &str) -> Result<Conversation> {
    let find = || sqlx::query_scalar::<_, String>("select id from planning_conversations where project_id=$1 and kind='mcp' and design_task_id is null").bind(project_id);
    if let Some(id) = find().fetch_optional(db).await? {
        return conversation(db, &id).await;
    }
    sqlx::query("insert into planning_conversations(id,project_id,title,kind) values($1,$2,'External agents','mcp') on conflict do nothing")
        .bind(new_id("pconv"))
        .bind(project_id)
        .execute(db)
        .await?;
    let id = find().fetch_optional(db).await?.ok_or_else(|| thrown("Could not create the external agent approval conversation."))?;
    conversation(db, &id).await
}

fn external_answer(row: &Map<String, Value>, outcome: Option<Value>) -> Value {
    let status = js::to_string(row.get("status")).unwrap_or_else(|| "pending".into());
    let stored = row.get("result").filter(|result| js::truthy(Some(result))).map(stored_json);
    let error = outcome
        .as_ref()
        .and_then(|outcome| outcome.get("error"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| stored.as_ref().and_then(|stored| stored.get("error")).and_then(Value::as_str).map(str::to_string));
    let message = match status.as_str() {
        "pending" => PENDING_APPROVAL_MESSAGE.to_string(),
        "applied" => "The existing autonomy rules applied this proposal and started eligible work.".to_string(),
        _ => error.unwrap_or_else(|| "The existing autonomy or eligibility rules refused this proposal.".to_string()),
    };
    json!({ "actionId": text(row, "id"), "status": status, "outcome": outcome.or(stored), "message": message })
}

pub async fn propose_external_work(p: &Planning<'_>, input: &ExternalWork<'_>) -> Result<Value> {
    let _one = PROPOSING.lock().await;
    let db = p.db();
    let project: Option<String> = sqlx::query_scalar("select id from projects where id=$1").bind(input.project_id).fetch_optional(db).await?;
    if project.is_none() {
        return Err(thrown("Unknown project"));
    }
    let task = task_in_project(db, input.task_id, input.project_id).await?;
    let status = text(&task, "status");
    if status == "cancelled" || status == "done" {
        return Err(thrown("Reopen this ticket before starting a worker."));
    }
    let c = external_conversation(db, input.project_id).await?;
    let request_key = js::truncate(&format!("mcp:{}:{}", input.client_id, input.request_key), 240);
    let read = |key: &str| {
        sqlx::query("select id,status,result from planning_actions where conversation_id=$1 and request_key=$2").bind(c.id.clone()).bind(key.to_string())
    };
    if let Some(existing) = read(&request_key).fetch_optional(db).await? {
        return Ok(external_answer(&node_row(&existing), None));
    }
    planning::reconcile_delegations(db, input.project_id).await?;
    let task_id = text(&task, "id");
    if task_has_active_work(db, &task_id).await? {
        return Err(thrown(ALREADY_STARTED));
    }
    let action = json!({ "kind": "delegate", "taskId": task_id, "objective": input.objective, "constraints": [], "risk": input.risk });
    sqlx::query(
        "insert into chat_turns(id,surface,chat_id,conversation_id,request_key,status,adapter,model,finished_at)
         values($1,'planning',$2,$2,$3,'completed','mcp','mcp',now()) on conflict (surface,chat_id,request_key) do nothing",
    )
    .bind(new_id("pturn"))
    .bind(&c.id)
    .bind(&request_key)
    .execute(db)
    .await?;
    let turn: String = sqlx::query_scalar("select id from chat_turns where conversation_id=$1 and request_key=$2")
        .bind(&c.id)
        .bind(&request_key)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| thrown("Could not record the external work request."))?;
    supersede_task_delegates(db, &task_id, SUPERSEDED_BY_NEWER, None).await?;
    let automatic = settings(db, input.project_id).await?.autonomy == PlanningAutonomy::Delegate;
    let action_id = new_id("paction");
    sqlx::query(
        "insert into planning_actions
           (id,conversation_id,turn_id,request_key,action,reason,expected_updated_at,project_task_id,actor_kind,actor_id,actor_name,decided_by)
         values($1,$2,$3,$4,$5::jsonb,$6,(select updated_at from project_tasks where id=$7),$7,'mcp',$8,$9,$10)
         on conflict (conversation_id,request_key) do nothing",
    )
    .bind(&action_id)
    .bind(&c.id)
    .bind(&turn)
    .bind(&request_key)
    .bind(&action)
    .bind(input.reason)
    .bind(&task_id)
    .bind(input.client_id)
    .bind(input.client_name)
    .bind(automatic.then(|| pm_actor(&c.id)))
    .execute(db)
    .await?;
    let row = node_row(&read(&request_key).fetch_optional(db).await?.ok_or_else(|| thrown("Could not record the external work proposal."))?);
    let actor = json!({ "kind": "mcp", "id": input.client_id, "name": input.client_name });
    let row_id = text(&row, "id");
    if row_id == action_id {
        event(db, &c, Some(&turn), "action.proposed", json!({ "actionId": action_id, "reason": input.reason, "action": action, "actor": actor })).await?;
    }
    let mut outcome = None;
    if automatic {
        match apply_action(p, &row_id, &pm_actor(&c.id)).await {
            Ok(applied) => outcome = Some(applied),
            Err(err) => {
                let action = action.as_object().cloned().unwrap_or_default();
                fail_unstarted_delegation(db, &c, Some(&turn), &row_id, &action, input.reason, &err, Some(actor)).await?;
                return Err(err);
            }
        }
    } else {
        event(db, &c, Some(&turn), "panel.focus", json!({ "panel": "decision", "actionId": row_id, "reason": input.reason })).await?;
    }
    changed(db, input.project_id, &c.id).await?;
    let current = sqlx::query("select id,status,result from planning_actions where id=$1").bind(&row_id).fetch_optional(db).await?.map(|row| node_row(&row));
    Ok(external_answer(current.as_ref().unwrap_or(&row), outcome))
}


/// The actor of what a project manager does by itself.
pub fn pm_actor(conversation_id: &str) -> String {
    format!("planning:{conversation_id}")
}

/// Applies a proposal that `by` approved. One that could not even be tried goes on waiting for the user.
pub async fn apply_action(p: &Planning<'_>, id: &str, by: &str) -> Result<Value> {
    let _one = APPLYING.lock().await;
    {
        let mut busy = BUSY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !busy.insert(id.to_string()) {
            return Err(thrown("Action is already being applied"));
        }
    }
    let applied = apply_now(p, id, by).await;
    if applied.is_err() {
        release_untried(p.db(), Some(id)).await?;
    }
    BUSY.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(id);
    applied
}

async fn release_untried(db: &PgPool, id: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("update planning_actions set decided_by=null where status='pending' and decided_by is not null and ($1::text is null or id=$1)").bind(id).execute(db).await.map(drop)
}

pub fn busy(id: &str) -> bool {
    BUSY.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(id)
}

async fn action_row(db: &PgPool, id: &str) -> Result<Map<String, Value>> {
    let row = sqlx::query("select a.*,c.project_id from planning_actions a join planning_conversations c on c.id=a.conversation_id where a.id=$1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| thrown("Action not found"))?;
    Ok(node_row(&row))
}

fn parsed_action(row: &Map<String, Value>) -> Result<Map<String, Value>> {
    let stored = stored_json(row.get("action").unwrap_or(&Value::Null));
    let parsed: PlanningActionInput = crate::domain::tool_input::parse(Some(&stored))?;
    Ok(serde_json::to_value(&parsed)?.as_object().cloned().unwrap_or_default())
}

fn present(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|value| !value.is_null()) {
        map.insert(key.into(), value.clone());
    }
}

fn insert_project_worker(payload: &mut Map<String, Value>, settings: &PlanningSettings) {
    if let Some(adapter) = settings.worker_adapter.as_deref().filter(|adapter| !adapter.is_empty()) {
        payload.insert("adapter".into(), json!(adapter));
        if let Some(model) = settings.worker_model.as_deref().filter(|model| !model.is_empty()) {
            payload.insert("model".into(), json!(model));
        }
    }
}

fn names_choice_without_adapter(action: &Map<String, Value>) -> bool {
    let named = |key: &str| action.get(key).is_some_and(|value| !value.is_null());
    !named("adapter") && (named("model") || named("profileId"))
}

fn insert_named_worker(payload: &mut Map<String, Value>, action: &Map<String, Value>) -> bool {
    if !action.get("adapter").is_some_and(|adapter| js::truthy(Some(adapter))) {
        return false;
    }
    payload.insert("adapter".into(), action["adapter"].clone());
    present(payload, "model", action.get("model"));
    present(payload, "profileId", action.get("profileId"));
    true
}

async fn command_for(p: &Planning<'_>, id: &str, a: &Map<String, Value>, action: &Map<String, Value>, task: Option<&Map<String, Value>>, target: Option<&(Map<String, Value>, String)>) -> Result<Option<(&'static str, Value)>> {
    let project_id = text(a, "project_id");
    let workstream = || json!({ "workstreamId": text(action, "workstreamId") });
    let decision = |key: &str| action.get(key).cloned().and_then(|value| serde_json::from_value::<DesignDecision>(value).ok());
    Ok(Some(match kind_of(action) {
        "archive_workstream" => ("workstream.archive", workstream()),
        "unarchive_workstream" => ("workstream.unarchive", workstream()),
        "stop_workstream" => ("run.cancel", json!({ "runId": target.map(|target| target.1.clone()) })),
        "retry_workstream" => ("task.retry", json!({ "runId": target.map(|target| target.1.clone()) })),
        "fork_workstream" => {
            let mut payload = Map::new();
            payload.insert("workstreamId".into(), json!(text(action, "workstreamId")));
            payload.insert("archiveSource".into(), json!(true));
            if action.get("adapter").is_some_and(|adapter| js::truthy(Some(adapter))) {
                payload.insert("adapter".into(), action["adapter"].clone());
                payload.insert("profileId".into(), json!(js::to_string(action.get("profileId")).unwrap_or_default()));
            }
            if action.get("model").is_some_and(|model| js::truthy(Some(model))) {
                payload.insert("model".into(), action["model"].clone());
            }
            ("workstream.forkTranscript", Value::Object(payload))
        }
        "fix_workstream_conflicts" => ("workstream.fixConflicts", workstream()),
        "message_workstream" => {
            let finished = target.is_some_and(|(ws, _)| ws.get("status").and_then(Value::as_str) == Some("done"));
            let message = text(action, "text");
            let message = if finished { format!("{FINISHED_WORKSTREAM_NOTE}\n\n{message}") } else { message };
            let reached = target.map_or_else(|| text(action, "workstreamId"), |(ws, _)| text(ws, "id"));
            ("workstream.message", json!({ "workstreamId": reached, "text": message }))
        }
        "start_investigation" => {
            let scope = action.get("scope").and_then(Value::as_str);
            let mut payload = agent_threads::investigation_task(p.db(), &project_id, agent_threads::PM_ASKER, &text(action, "title"), &text(action, "question"), scope).await?;
            if !insert_named_worker(&mut payload, action) {
                insert_project_worker(&mut payload, &settings(p.db(), &project_id).await?);
            }
            if let Some(runtime_id) = action.get("runtimeId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                payload.insert("runtimeId".into(), json!(runtime_id));
            }
            ("task.create", Value::Object(payload))
        }
        "decide_discovery" => (
            "projectTask.decideDiscovery",
            json!({ "taskId": text(action, "taskId"), "decision": action.get("decision"), "packages": action.get("packages") }),
        ),
        "create_task" => {
            let objective = text(action, "objective");
            let objective = match (decision("designDecision"), action.get("designReason").and_then(Value::as_str).filter(|reason| !reason.is_empty())) {
                (Some(decision), Some(reason)) => with_design_decision(&objective, decision, reason),
                _ => objective,
            };
            let mut payload = Map::new();
            payload.insert("projectId".into(), json!(project_id));
            payload.insert("title".into(), action.get("title").cloned().unwrap_or(Value::Null));
            payload.insert("objective".into(), json!(objective));
            payload.insert("status".into(), action.get("status").cloned().unwrap_or(Value::Null));
            if let Some(application) = action.get("applicationId").filter(|value| js::truthy(Some(value))) {
                payload.insert("applicationId".into(), application.clone());
            }
            if let Some(decision) = decision("designDecision") {
                payload.insert("needsDesign".into(), json!(decision == DesignDecision::Required));
            }
            present(&mut payload, "needs", action.get("needs"));
            ("projectTask.create", Value::Object(payload))
        }
        "update_task" => {
            let mut payload = action.clone();
            let reason = action.get("designReason").and_then(Value::as_str).filter(|reason| !reason.is_empty());
            if let (Some(decision), Some(reason)) = (decision("designDecision"), reason) {
                let base = match action.get("objective").and_then(Value::as_str) {
                    Some(objective) => objective.to_string(),
                    None => task.map(|task| js::to_string(task.get("objective")).unwrap_or_default()).unwrap_or_default(),
                };
                payload.insert("objective".into(), json!(with_design_decision(&base, decision, reason)));
                payload.insert("needsDesign".into(), json!(decision == DesignDecision::Required));
            }
            ("projectTask.update", Value::Object(payload))
        }
        "refine_note" => {
            let design = action.get("designDecision").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!("not_required"));
            let reason = action
                .get("designReason")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| json!("No design decision was recorded on this older proposal."));
            let mut payload = Map::new();
            payload.insert("projectId".into(), json!(project_id));
            payload.insert("noteId".into(), action.get("noteId").cloned().unwrap_or(Value::Null));
            let update = action.get("intent").and_then(Value::as_str) == Some("update");
            if update {
                payload.insert("taskId".into(), action.get("targetTaskId").cloned().unwrap_or(Value::Null));
            } else {
                payload.insert("proposalId".into(), json!(id));
            }
            for key in ["title", "outcome", "boundaries", "acceptanceCriteria"] {
                payload.insert(key.into(), action.get(key).cloned().unwrap_or(Value::Null));
            }
            if !update {
                payload.insert("status".into(), action.get("status").cloned().unwrap_or(Value::Null));
            }
            payload.insert("designDecision".into(), design);
            payload.insert("designReason".into(), reason);
            (if update { "projectNote.refineUpdate" } else { "projectNote.refineCreate" }, Value::Object(payload))
        }
        "add_repository" => {
            let full_name = text(action, "fullName");
            let name = match action.get("name").and_then(Value::as_str) {
                Some(name) => name.to_string(),
                None => full_name.rsplit('/').next().unwrap_or(&full_name).to_string(),
            };
            let mut payload = Map::new();
            payload.insert("projectId".into(), json!(project_id));
            payload.insert("name".into(), json!(name));
            present(&mut payload, "remoteUrl", action.get("remoteUrl"));
            present(&mut payload, "defaultBranch", action.get("defaultBranch"));
            ("project.addRepository", Value::Object(payload))
        }
        "create_repository" => return Ok(None),
        "save_mcp" => {
            let mut payload = Map::new();
            payload.insert("projectId".into(), json!(project_id));
            for (key, value) in action {
                if key != "kind" && !(key == "mcpId" && !js::truthy(Some(value))) {
                    payload.insert(key.clone(), value.clone());
                }
            }
            ("project.mcp.save", Value::Object(payload))
        }
        "remove_mcp" => ("project.mcp.remove", json!({ "projectId": project_id, "mcpId": action.get("mcpId") })),
        "save_application" => {
            let mut payload = Map::new();
            payload.insert("projectId".into(), json!(project_id));
            if let Some(id) = action.get("applicationId").filter(|value| js::truthy(Some(value))) {
                payload.insert("applicationId".into(), id.clone());
            }
            if let Some(name) = action.get("name").filter(|value| js::truthy(Some(value))) {
                payload.insert("name".into(), name.clone());
            }
            if let Some(repo) = action.get("repoId") {
                payload.insert("repoId".into(), repo.clone());
            }
            if action.get("remove") == Some(&Value::Bool(true)) {
                payload.insert("remove".into(), json!(true));
            }
            ("project.application.save", Value::Object(payload))
        }
        _ => {
            let task = task.ok_or_else(|| anyhow!("a delegation names its task"))?;
            let settings = settings(p.db(), &project_id).await?;
            let mut payload = Map::new();
            if !insert_named_worker(&mut payload, action) {
                match stored_task_worker(task) {
                    Some(stored) => {
                        payload.insert("adapter".into(), json!(stored.adapter));
                        if let Some(model) = stored.model {
                            payload.insert("model".into(), json!(model));
                        }
                        if let Some(profile) = stored.profile_id {
                            payload.insert("profileId".into(), json!(profile));
                        }
                    }
                    None => insert_project_worker(&mut payload, &settings),
                }
            }
            payload.insert("projectId".into(), json!(project_id));
            payload.insert("projectTaskId".into(), json!(text(action, "taskId")));
            present(&mut payload, "repoId", action.get("repoId"));
            present(&mut payload, "needs", action.get("needs"));
            payload.insert("title".into(), task.get("title").cloned().unwrap_or(Value::Null));
            let constraints: Vec<String> = action.get("constraints").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            payload.insert("objective".into(), json!(with_user_constraints(&text(action, "objective"), &constraints)));
            payload.insert("risk".into(), action.get("risk").cloned().unwrap_or(Value::Null));
            ("task.create", Value::Object(payload))
        }
    }))
}

async fn apply_now(p: &Planning<'_>, id: &str, by: &str) -> Result<Value> {
    let db = p.db();
    let mut a = action_row(db, id).await?;
    let mut action = parsed_action(&a)?;
    let status = text(&a, "status");
    if status != "pending" {
        if status == "applied" && kind_of(&action) != "delegate" {
            return Ok(json!({ "ok": true, "result": a.get("result").cloned().unwrap_or(Value::Null) }));
        }
        return Err(action_not_live(&status, a.get("result")));
    }
    let project_id = text(&a, "project_id");
    if kind_of(&action) == "delegate" {
        planning::reconcile_delegations(db, &project_id).await?;
        a = action_row(db, id).await?;
        let status = text(&a, "status");
        if status != "pending" {
            return Err(action_not_live(&status, a.get("result")));
        }
        action = parsed_action(&a)?;
    }
    let kind = kind_of(&action).to_string();
    let mut task = None;
    if action.contains_key("taskId") {
        task = Some(task_in_project(db, &text(&action, "taskId"), &project_id).await?);
        let current: Option<String> = sqlx::query_scalar(
            "select t.id from project_tasks t join planning_actions a on t.id=a.action->>'taskId' where a.id=$1 and t.updated_at=a.expected_updated_at",
        )
        .bind(id)
        .fetch_optional(db)
        .await?;
        if current.is_none() {
            return Err(thrown(STALE_TASK));
        }
    }
    if kind == "refine_note" {
        let check = sqlx::query(
            "select s.id, n.id as note_id, n.status as note_status
               from note_refinement_sessions s
               join note_refinement_items i on i.session_id=s.id and i.note_id=$3
               join project_notes n on n.id=i.note_id and n.project_id=s.project_id
              where s.id=$1 and s.conversation_id=$2 and s.project_id=$4",
        )
        .bind(text(&action, "sessionId"))
        .bind(text(&a, "conversation_id"))
        .bind(text(&action, "noteId"))
        .bind(&project_id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| thrown("This refinement session does not belong to the conversation or project."))?;
        if check.try_get::<Option<String>, _>("note_status")?.as_deref() == Some("dismissed") {
            return Err(thrown("The note was dismissed from this refinement session, so this proposal can no longer create a ticket."));
        }
        let target = action.get("targetTaskId").and_then(Value::as_str).filter(|target| !target.is_empty()).map(str::to_string);
        if action.get("intent").and_then(Value::as_str) == Some("update") {
            let target = target.ok_or_else(|| thrown("An update proposal needs a linked ticket."))?;
            task = Some(task_in_project(db, &target, &project_id).await?);
            let linked: Option<String> = sqlx::query_scalar("select id from project_note_tickets where note_id=$1 and task_id=$2 and project_id=$3")
                .bind(text(&action, "noteId"))
                .bind(&target)
                .bind(&project_id)
                .fetch_optional(db)
                .await?;
            if linked.is_none() {
                return Err(thrown("This ticket is no longer linked to the note."));
            }
            let expected = a.get("expected_updated_at").filter(|value| !value.is_null()).and_then(Value::as_str).map(str::to_string);
            if expected.is_some() {
                let same: Option<i32> = sqlx::query_scalar(
                    "select 1 from project_tasks t join planning_actions a on a.id=$2 where t.id=$1 and t.updated_at=a.expected_updated_at",
                )
                .bind(&target)
                .bind(id)
                .fetch_optional(db)
                .await?;
                if same.is_none() {
                    return Err(thrown(STALE_TASK));
                }
            }
        } else if target.is_some() {
            return Err(thrown("A new ticket proposal must not name an existing ticket."));
        }
    }
    if kind == "delegate" {
        let row = task.as_ref().expect("a delegation names its task");
        let status = text(row, "status");
        if status == "cancelled" || status == "done" {
            return Err(thrown("Reopen this task before starting a worker."));
        }
        let task_id = text(&action, "taskId");
        if task_has_active_work(db, &task_id).await? {
            planning::supersede_action(db, id, ALREADY_STARTED, None).await?;
            supersede_task_delegates(db, &task_id, ALREADY_STARTED, None).await?;
            return Err(thrown(ALREADY_STARTED));
        }
        if let Some(full) = board_start::capacity_refusal(&p.reach).await? {
            return Err(thrown(full));
        }
    }
    let target = if is_workstream_action(&kind) { Some(workstream_action_target(db, &action, &project_id).await?) } else { None };
    if starts_worker(&kind) {
        if let Some(full) = board_start::capacity_refusal(&p.reach).await? {
            return Err(thrown(full));
        }
    }
    let actor_id = a.get("actor_id").filter(|value| js::truthy(Some(value))).map(|value| js::to_string(Some(value)).unwrap_or_default());
    let actor_kind = js::to_string(a.get("actor_kind"));
    let conversation_id = text(&a, "conversation_id");
    let c = conversation(db, &conversation_id).await?;
    let mut tx = db.begin().await?;
    let claimed: Option<String> =
        sqlx::query_scalar("update planning_actions set status='applying',decided_by=$2,decided_at=now() where id=$1 and status='pending' returning id").bind(id).bind(by).fetch_optional(&mut *tx).await?;
    if claimed.is_none() {
        return Err(thrown("Action was already processed"));
    }
    let delegation = NewDelegation {
        request_key: delegations::action_key(id),
        project_id: project_id.clone(),
        kind: if kind == "start_investigation" { DelegationKind::Investigation } else { DelegationKind::Work },
        title: task.as_ref().map_or_else(|| text(&action, "title"), |task| text(task, "title")),
        ticket_id: task.as_ref().map(|task| text(task, "id")),
        by: delegated_by(db, &c, actor_id.as_deref().filter(|_| actor_kind.as_deref() == Some("mcp"))).await?,
    };
    if kind == "delegate" {
        delegations::open(&mut tx, &delegation).await?;
    }
    tx.commit().await?;
    let command_actor = match &actor_id {
        Some(actor) if actor_kind.as_deref() == Some("mcp") => format!("mcp:{actor}"),
        Some(actor) => actor.clone(),
        None => pm_actor(&conversation_id),
    };
    let ran = async {
        if kind == "save_playbook" {
            return planning_playbook::save(db, &project_id, &text(&a, "turn_id"), &text(&a, "reason"), &action).await;
        }
        Ok::<Value, anyhow::Error>(match command_for(p, id, &a, &action, task.as_ref(), target.as_ref()).await? {
            Some((_, payload)) if kind == "start_investigation" => {
                start_investigation(p, &c, a.get("turn_id").and_then(Value::as_str), &action, &payload, &delegation, &command_actor).await?
            }
            Some((command, payload)) => board_start::execute_command(&p.reach, command, payload, &command_actor).await?,
            None => create_and_link_repository(p, &project_id, &action, &command_actor).await?,
        })
    };
    let result = match ran.await {
        Ok(result) => result,
        Err(err) => {
            let mut tx = db.begin().await?;
            settle(&mut tx, id, &json!({ "ok": false, "error": err.to_string() })).await?;
            tx.commit().await?;
            return Err(err);
        }
    };
    let ok = result["ok"] == Value::Bool(true);
    let mut payload = Map::new();
    payload.insert("actionId".into(), json!(id));
    payload.insert("action".into(), Value::Object(action.clone()));
    payload.insert("reason".into(), a.get("reason").cloned().unwrap_or(Value::Null));
    if let Some(fields) = result.as_object() {
        payload.extend(fields.clone());
    }
    if let Some(actor) = &actor_id {
        let name = a.get("actor_name").filter(|value| !value.is_null()).map(|value| js::to_string(Some(value)).unwrap_or_default()).unwrap_or_else(|| actor.clone());
        payload.insert("actor".into(), json!({ "kind": actor_kind.clone().unwrap_or_else(|| "system".into()), "id": actor, "name": name }));
    }
    let turn_id = a.get("turn_id").and_then(Value::as_str).map(str::to_string);
    let mut tx = db.begin().await?;
    settle(&mut tx, id, &result).await?;
    planning_turns::event_in(&mut tx, c.surface(), &c.id, turn_id.as_deref(), "action.result", &payload).await?;
    tx.commit().await?;
    if kind == "delegate" && ok {
        supersede_task_delegates(db, &text(&action, "taskId"), ALREADY_STARTED, None).await?;
    }
    if kind == "refine_note" && ok {
        note_refinement::mark_note_promoted_in_refinements(db, &text(&action, "noteId")).await?;
        note_refinement::refresh_refinement_session_state(db, &text(&action, "sessionId")).await?;
    }
    if kind == "save_mcp" && ok {
        if let Some(mcp) = result.pointer("/result/mcp") {
            ask_for_mcp_credentials(db, &c, turn_id.as_deref(), &project_id, mcp).await?;
        }
    }
    if kind == "add_repository" && ok {
        let _ = resume_requested_tickets(p, &project_id).await;
    }
    changed(db, &project_id, &c.id).await?;
    if c.kind() == "breakout" && ok {
        let _ = planning_turns::continue_after_approval(p.hub, &c.id).await;
    }
    Ok(result)
}

/// Records how applying an action went. A start that was refused also ends the delegation it was for.
async fn settle(tx: &mut PgConnection, id: &str, result: &Value) -> Result<()> {
    let ok = result["ok"] == Value::Bool(true);
    sqlx::query("update planning_actions set status=$2,result=$3::jsonb where id=$1 and status='applying'")
        .bind(id)
        .bind(if ok { "applied" } else { "failed" })
        .bind(result)
        .execute(&mut *tx)
        .await?;
    if !ok {
        delegations::refused(tx, id, result["error"].as_str().unwrap_or("The work could not be started.")).await?;
    }
    Ok(())
}

async fn delegated_by(db: &PgPool, c: &Conversation, client: Option<&str>) -> Result<DelegatedBy> {
    let Some(client) = client else { return Ok(DelegatedBy::Chat { surface: c.surface(), id: c.id.clone() }) };
    Ok(match client.strip_prefix(mcp_access::RUN_CLIENT_PREFIX) {
        Some(run_id) => match delegations::workstream_of(db, run_id).await? {
            Some(workstream_id) => DelegatedBy::Workstream(workstream_id),
            None => DelegatedBy::Client { id: client.to_string(), chat: Some(c.id.clone()) },
        },
        None => DelegatedBy::Client { id: client.to_string(), chat: Some(c.id.clone()) },
    })
}

async fn start_investigation(p: &Planning<'_>, c: &Conversation, turn_id: Option<&str>, action: &Map<String, Value>, payload: &Value, delegation: &NewDelegation, actor: &str) -> Result<Value> {
    crate::plugins::refresh_harness_registry(p.db()).await?;
    let input = match parse_command("task.create", Some(payload)) {
        Ok(CommandInput::TaskCreate(input)) => input,
        Ok(_) => return Err(thrown("the investigation could not be described")),
        Err(error) => return Ok(refused(error.message())),
    };
    let project_name: Option<String> = sqlx::query_scalar("select name from projects where id=$1").bind(&c.project_id).fetch_optional(p.db()).await?;
    let asker = Asker { kind: "pm", surface: c.surface(), chat_id: c.id.clone(), name: agent_threads::pm_name(project_name.as_deref().unwrap_or("Project")) };
    let (title, question) = (text(action, "title"), text(action, "question"));
    let asked = Investigation { asker: &asker, title: &title, question: &question, turn_id };
    let origin = Origin { delegation: Some(delegation), answers: Some(&asked), ..Origin::default() };
    Ok(answer(create_task_from(&p.reach, &input, actor, &origin).await?))
}

const INTERRUPTED_START: &str = "The server restarted before this work could start. Propose it again.";
const INTERRUPTED_ACTION: &str = "The server restarted while this was being applied. Check whether it took effect before you propose it again.";

/// Settles the actions a restart interrupted: a start that made its run was applied, and everything else says what to check.
pub async fn recover_applying(db: &PgPool) -> Result<usize> {
    release_untried(db, None).await?;
    let ids: Vec<String> = sqlx::query_scalar("select id from planning_actions where status='applying' order by created_at, id").fetch_all(db).await?;
    for id in &ids {
        let a = action_row(db, id).await?;
        let action = stored_object(a.get("action").cloned());
        let c = conversation(db, &text(&a, "conversation_id")).await?;
        let result = if matches!(kind_of(&action), "delegate" | "start_investigation") {
            match delegations::taken_up(db, id).await? {
                Some(made) => json!({ "ok": true, "result": made }),
                None => refused(INTERRUPTED_START),
            }
        } else {
            refused(INTERRUPTED_ACTION)
        };
        let mut payload = result.as_object().cloned().unwrap_or_default();
        payload.extend([("actionId".into(), json!(id)), ("action".into(), Value::Object(action)), ("reason".into(), json!(a.get("reason")))]);
        let mut tx = db.begin().await?;
        settle(&mut tx, id, &result).await?;
        planning_turns::event_in(&mut tx, c.surface(), &c.id, a.get("turn_id").and_then(Value::as_str), "action.result", &payload).await?;
        tx.commit().await?;
        changed(db, &c.project_id, &c.id).await?;
    }
    Ok(ids.len())
}

async fn ask_for_mcp_credentials(db: &PgPool, c: &Conversation, turn_id: Option<&str>, project_id: &str, mcp: &Value) -> Result<()> {
    if c.kind() != "pm" {
        return Ok(());
    }
    let mcp_id = mcp.get("id").and_then(Value::as_str).unwrap_or_default();
    for credential in mcp.get("credentials").and_then(Value::as_array).into_iter().flatten() {
        if credential.get("stored") == Some(&Value::Bool(true)) {
            continue;
        }
        let env_var = credential.get("envVar").and_then(Value::as_str).unwrap_or_default();
        let mut tx = db.begin().await?;
        let requested = project_mcps::request_project_mcp_credential(&mut tx, project_id, mcp_id, env_var, turn_id).await?;
        tx.commit().await?;
        if let Ok((request, true)) = requested {
            event(db, c, turn_id, "config.requested", json!({ "request": request })).await?;
        }
    }
    Ok(())
}

pub async fn resume_requested_tickets(p: &Planning<'_>, project_id: &str) -> Result<()> {
    let db = p.db();
    let tasks: Vec<String> = sqlx::query_scalar("select id from project_tasks where project_id=$1 and discovery->>'status'='blocked'").bind(project_id).fetch_all(db).await?;
    for id in tasks {
        let actions: Vec<String> =
            sqlx::query_scalar("select status from planning_actions where project_task_id=$1 and action->>'kind'='add_repository'").bind(&id).fetch_all(db).await?;
        let configs: Vec<String> = sqlx::query_scalar("select status from configuration_requests where project_task_id=$1").bind(&id).fetch_all(db).await?;
        if actions.len() + configs.len() == 0 || actions.iter().any(|status| status != "applied") || configs.iter().any(|status| status != "set") {
            continue;
        }
        sqlx::query("update planning_actions set project_task_id=null where project_task_id=$1 and action->>'kind'='add_repository'").bind(&id).execute(db).await?;
        sqlx::query("update configuration_requests set project_task_id=null where project_task_id=$1").bind(&id).execute(db).await?;
        let _started = board_start::start_project_task(&p.reach, &id, "discovery", "access_granted", board_start::Overrides::default()).await?;
    }
    Ok(())
}

pub async fn dismiss(p: &Planning<'_>, id: &str, by: &str) -> Result<Value> {
    let db = p.db();
    let current = sqlx::query("select status,result from planning_actions where id=$1").bind(id).fetch_optional(db).await?.ok_or_else(|| thrown("Pending action not found"))?;
    let status: String = current.try_get("status")?;
    if status != "pending" {
        return Err(action_not_live(&status, current.try_get::<Option<Value>, _>("result")?.as_ref()));
    }
    let a = sqlx::query("update planning_actions set status='dismissed',decided_by=$2,decided_at=now() where id=$1 and status='pending' returning conversation_id,turn_id,action,reason,project_task_id")
        .bind(id)
        .bind(by)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| thrown("Pending action not found"))?;
    let c = conversation(db, &a.try_get::<String, _>("conversation_id")?).await?;
    let dismissed = stored_object(a.try_get("action")?);
    let turn_id: Option<String> = a.try_get("turn_id")?;
    event(db, &c, turn_id.as_deref(), "action.dismissed", json!({ "actionId": id, "action": dismissed, "reason": a.try_get::<Option<String>, _>("reason")? })).await?;
    let task_id: Option<String> = a.try_get("project_task_id")?;
    if let (Some("add_repository"), Some(task_id)) = (dismissed.get("kind").and_then(Value::as_str), task_id.filter(|id| !id.is_empty())) {
        let what = format!("linking {}", js::to_string(dismissed.get("fullName")).unwrap_or_else(|| "undefined".into()));
        let reason = format!("You declined {what}. The ticket stays unstarted until it is available; link it or start the ticket again.");
        sqlx::query("update project_tasks set discovery = jsonb_set(discovery, '{missingAccess}', $2::jsonb), updated_at = now() where id = $1 and discovery->>'status' = 'blocked'")
            .bind(&task_id)
            .bind(json!(reason))
            .execute(db)
            .await?;
    }
    if dismissed.get("kind").and_then(Value::as_str) == Some("refine_note") {
        let session = js::to_string(dismissed.get("sessionId")).unwrap_or_else(|| "undefined".into());
        note_refinement::refresh_refinement_session_state(db, &session).await?;
        event(db, &c, turn_id.as_deref(), "refinement.proposal_rejected", json!({ "sessionId": dismissed.get("sessionId"), "noteId": dismissed.get("noteId"), "actionId": id }))
            .await?;
    }
    changed(db, &c.project_id, &c.id).await?;
    Ok(json!({ "ok": true }))
}
