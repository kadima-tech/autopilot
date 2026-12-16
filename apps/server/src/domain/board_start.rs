use anyhow::{anyhow, Result};
use autopilot_contracts::commands::{parse_command, DesignTicketStart, TaskCreate};
use autopilot_contracts::domain::Risk;
use autopilot_contracts::js;
use autopilot_contracts::planning::PlanningAutonomy;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::Row;
use tokio::sync::Mutex;

use crate::domain::commands::refused;
use crate::domain::discovery::discovery_from_row;
use crate::domain::hosted_commands::{self, Reach};
use crate::domain::project_task_start::{active_project_task_work, board_start_requires_approval, design_block};
use crate::domain::repeat_report::{investigation_due, INVESTIGATION_START_NOTE};
use crate::domain::task_worker::planning_settings_from;
use crate::domain::workflow_dispatch::{deliver_workflow_event, discovery_gate, workflow_entry_node_id, Gate, WorkflowEvent};
use crate::domain::{commands, conductor, dispatch, environments, runtime_commands, store, tasks, workstream_lifecycle};
use crate::plugin_host::TrackerCall;
use crate::stream;

static BOARD_STARTS: Mutex<()> = Mutex::const_new(());

#[derive(Default, Clone)]
pub struct Overrides {
    pub repo_id: Option<String>,
    pub objective: Option<String>,
    /// Not offered at the entry again.
    pub from_workflow: bool,
    /// Takes no new agent slot.
    pub replaces_worker: bool,
    /// Its title, harness, risk, approval rule and attachments are kept; the start's repository and objective replace its own.
    pub request: Option<TaskCreate>,
}

impl Overrides {
    pub fn from_value(value: &Value) -> Overrides {
        let text = |name: &str| value.get(name).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
        Overrides {
            repo_id: text("repoId"),
            objective: text("objective"),
            from_workflow: value.get("fromWorkflow") == Some(&Value::Bool(true)),
            replaces_worker: value.get("replacesWorker") == Some(&Value::Bool(true)),
            request: None,
        }
    }
}

#[derive(Default)]
pub struct Outcome {
    pub started: bool,
    pub state: &'static str,
    pub kind: Option<&'static str>,
    pub message: Option<String>,
    pub error: Option<String>,
    pub workstream_id: Option<String>,
    pub approval_id: Option<String>,
    pub requires_approval: Option<bool>,
    /// A discovery node is judging it: not refused, and the node starts it when it is ready.
    pub held: bool,
    pub created: Option<Value>,
}

impl Outcome {
    fn refused(kind: Option<&'static str>, error: String) -> Outcome {
        Outcome { state: "refused", kind, error: Some(error), ..Outcome::default() }
    }

    /// Why the start left nothing working the ticket; none when a worker started, waits for its approval, or discovery holds it.
    pub fn not_started(&self) -> Option<String> {
        if self.held || matches!(self.state, "started" | "approval") {
            return None;
        }
        Some(self.error.clone().or_else(|| self.message.clone()).filter(|error| !error.is_empty()).unwrap_or_else(|| "The worker could not be started.".into()))
    }

    pub fn fields(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        fields.insert("started".into(), json!(self.started));
        fields.insert("startState".into(), json!(self.state));
        let present = |value: &Option<String>| value.clone().filter(|text| !text.is_empty());
        for (key, value) in [
            ("startKind", self.kind.map(str::to_string)),
            ("startMessage", present(&self.message)),
            ("startError", present(&self.error)),
            ("workstreamId", present(&self.workstream_id)),
            ("approvalId", present(&self.approval_id)),
        ] {
            if let Some(value) = value {
                fields.insert(key.into(), json!(value));
            }
        }
        if let Some(requires) = self.requires_approval {
            fields.insert("requiresApproval".into(), json!(requires));
        }
        fields
    }
}

struct Attempt<'a> {
    task_id: &'a str,
    actor: &'a str,
    trigger: &'a str,
    kind: &'static str,
}

impl Attempt<'_> {
    async fn record(&self, reach: &Reach<'_>, outcome: &Outcome) -> Result<()> {
        let stored: Option<Value> =
            sqlx::query_scalar("select sync_state from project_tasks where id = $1").bind(self.task_id).fetch_optional(reach.db).await?.flatten();
        let mut snapshot = match stored.as_ref().map(crate::db::stored_json) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let mut last = Map::new();
        last.insert("at".into(), json!(crate::db::iso(chrono::Utc::now())));
        last.insert("actor".into(), json!(self.actor));
        last.insert("trigger".into(), json!(self.trigger));
        last.insert("kind".into(), json!(self.kind));
        last.insert("state".into(), json!(outcome.state));
        for (key, value) in [("workstreamId", &outcome.workstream_id), ("approvalId", &outcome.approval_id), ("error", &outcome.error), ("message", &outcome.message)] {
            if let Some(value) = value.as_ref().filter(|text| !text.is_empty()) {
                last.insert(key.into(), json!(value));
            }
        }
        snapshot.insert("lastStart".into(), Value::Object(last));
        snapshot.insert("lastStartError".into(), json!(outcome.error));
        sqlx::query("update project_tasks set sync_state = $2::jsonb, updated_at = now() where id = $1")
            .bind(self.task_id)
            .bind(Value::Object(snapshot))
            .execute(reach.db)
            .await?;
        Ok(())
    }

    async fn refuse(&self, reach: &Reach<'_>, error: impl Into<String>) -> Result<Outcome> {
        let outcome = Outcome::refused(Some(self.kind), error.into());
        self.record(reach, &outcome).await?;
        Ok(outcome)
    }
}

pub async fn capacity_refusal(reach: &Reach<'_>) -> Result<Option<String>> {
    match reach.hub {
        Some(hub) => dispatch::capacity_refusal(hub).await,
        None => Ok(None),
    }
}

pub async fn execute_command(reach: &Reach<'_>, kind: &str, payload: Value, actor: &str) -> Result<Value> {
    run_command(reach, kind, Some(&payload), actor).await
}

pub async fn run_command(reach: &Reach<'_>, kind: &str, payload: Option<&Value>, actor: &str) -> Result<Value> {
    crate::plugins::refresh_harness_registry(reach.db).await?;
    let command = match parse_command(kind, payload) {
        Ok(command) => command,
        Err(err) => return Ok(refused(err.message())),
    };
    let no_hub = || refused("This control plane does not hold the workers' connections");
    let result = match kind {
        _ if crate::domain::chat_engine::takes(reach.hub, kind, payload) => match reach.hub {
            Some(hub) => Box::pin(crate::domain::chat_engine::execute(hub, &command, actor)).await?,
            None => no_hub(),
        },
        _ if crate::plugin_host::COMMANDS.contains(&kind) => reach.host.execute(&command).await?,
        _ if environments::COMMANDS.contains(&kind) => environments::execute(reach, &command, payload, actor).await?,
        _ if crate::domain::releases::COMMANDS.contains(&kind) => crate::domain::releases::execute(reach, &command, actor).await?,
        _ if workstream_lifecycle::COMMANDS.contains(&kind) => workstream_lifecycle::execute(reach, &command, actor).await?,
        _ if hosted_commands::runs_here(kind, payload, reach.hub) => hosted_commands::execute(reach, &command, actor).await?,
        _ if conductor::COMMANDS.contains(&kind) => conductor::execute(reach.db, reach.data_dir, &command).await?,
        _ if runtime_commands::COMMANDS.contains(&kind) => match reach.hub {
            Some(hub) => runtime_commands::execute(hub, &command).await,
            None => no_hub(),
        },
        _ => commands::execute(reach.db, &command, actor).await?,
    };
    crate::domain::discovery_requests::after_command(reach.hub, kind, &result).await;
    Ok(result)
}

pub async fn start_project_task(reach: &Reach<'_>, task_id: &str, actor: &str, trigger: &str, overrides: Overrides) -> Result<Result<Value, String>> {
    let Some(outcome) = start_ticket(reach, task_id, actor, trigger, overrides).await? else { return Ok(Err("Unknown planning task".into())) };
    let mut result = Map::new();
    result.insert("taskId".into(), json!(task_id));
    result.extend(outcome.fields());
    Ok(Ok(Value::Object(result)))
}

/// Starts the step a finished one hands the ticket to; Err is why nothing started, which the caller surfaces.
pub async fn start_successor(reach: &Reach<'_>, task_id: &str, actor: &str, trigger: &str, overrides: Overrides) -> Result<Result<Outcome, String>> {
    let Some(outcome) = start_ticket(reach, task_id, actor, trigger, overrides).await? else { return Ok(Err("Unknown planning task".into())) };
    Ok(match outcome.not_started() {
        Some(error) => Err(error),
        None => Ok(outcome),
    })
}

/// `None` when the ticket does not exist.
pub async fn start_ticket(reach: &Reach<'_>, task_id: &str, actor: &str, trigger: &str, overrides: Overrides) -> Result<Option<Outcome>> {
    let mut tx = reach.db.begin().await?;
    let status: Option<String> = sqlx::query_scalar("select status from project_tasks where id = $1 for update").bind(task_id).fetch_optional(&mut *tx).await?;
    let Some(previous) = status else { return Ok(None) };
    if previous != "in_progress" && previous != "cancelled" {
        sqlx::query("update project_tasks set status = 'in_progress', updated_at = now() where id = $1").bind(task_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let outcome = auto_start(reach, task_id, actor, trigger, Some(&previous), overrides).await?;
    board_changed(reach).await?;
    Ok(Some(outcome))
}

/// Starts through the board like a drag to In Progress; work with no ticket, an investigation, and a design ticket keep the direct start.
pub async fn create_or_start(reach: &Reach<'_>, input: &TaskCreate, actor: &str) -> Result<Result<Value, String>> {
    let linked = input.project_task_id.as_deref().filter(|id| !id.is_empty()).map(str::to_string);
    if input.investigation || reach.hub.is_none() || (linked.is_none() && !input.ticket) {
        return tasks::create_task(reach, input, actor).await;
    }
    let task_id = match linked {
        Some(task_id) => {
            let kind: Option<Option<String>> = sqlx::query_scalar("select kind from project_tasks where id = $1 and project_id = $2")
                .bind(&task_id)
                .bind(&input.project_id)
                .fetch_optional(reach.db)
                .await?;
            if kind.is_none_or(|kind| kind.as_deref() == Some("design")) {
                return tasks::create_task(reach, input, actor).await;
            }
            task_id
        }
        None => {
            let ticket = json!({ "projectId": input.project_id, "title": input.title, "objective": input.objective, "status": "backlog" });
            let created = execute_command(reach, "projectTask.create", ticket, actor).await?;
            match created.pointer("/result/taskId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                Some(task_id) if created["ok"] == Value::Bool(true) => task_id.to_string(),
                _ => return Ok(Err(created["error"].as_str().unwrap_or("The ticket could not be created.").to_string())),
            }
        }
    };
    let overrides = Overrides { repo_id: input.repo_id.clone(), request: Some(input.clone()), ..Overrides::default() };
    let Some(outcome) = start_ticket(reach, &task_id, actor, "start", overrides).await? else { return Ok(Err("Unknown planning task".into())) };
    if outcome.held {
        let message = outcome.error.unwrap_or_default();
        return Ok(Ok(json!({ "projectTaskId": task_id, "started": false, "startState": "workflow", "startMessage": message })));
    }
    if !outcome.started {
        return Ok(Err(outcome.error.or(outcome.message).filter(|error| !error.is_empty()).unwrap_or_else(|| "The worker could not be started.".into())));
    }
    let mut answer = match &outcome.created {
        Some(Value::Object(created)) => created.clone(),
        _ => Map::new(),
    };
    answer.insert("projectTaskId".into(), json!(task_id));
    for (key, value) in outcome.fields() {
        answer.entry(key).or_insert(value);
    }
    Ok(Ok(Value::Object(answer)))
}

pub async fn board_changed(reach: &Reach<'_>) -> Result<()> {
    let mut conn = reach.db.acquire().await?;
    stream::publish_hint(&mut conn, StreamHintKind::Board).await?;
    Ok(())
}

/// One start at a time.
pub async fn auto_start(reach: &Reach<'_>, task_id: &str, actor: &str, trigger: &str, previous_status: Option<&str>, overrides: Overrides) -> Result<Outcome> {
    let _one = BOARD_STARTS.lock().await;
    start_now(reach, task_id, actor, trigger, previous_status, overrides).await
}

async fn start_now(reach: &Reach<'_>, task_id: &str, actor: &str, trigger: &str, previous_status: Option<&str>, mut overrides: Overrides) -> Result<Outcome> {
    let db = reach.db;
    let Some(task) = sqlx::query("select * from project_tasks where id = $1").bind(task_id).fetch_optional(db).await? else {
        return Ok(Outcome::refused(None, "Unknown planning task".into()));
    };
    let row = crate::db::node_row(&task);
    let kind = if row.get("kind").and_then(Value::as_str) == Some("design") { "design" } else { "feature" };
    let project_id: String = task.try_get("project_id")?;
    let attempt = Attempt { task_id, actor, trigger, kind };

    if task.try_get::<String, _>("status")? == "cancelled" || previous_status == Some("cancelled") {
        return attempt.refuse(reach, "Reopen this cancelled planning task before starting a worker.").await;
    }

    if let Some(active) = active_project_task_work(db, task_id).await? {
        let message = if active.awaiting_approval {
            "This ticket is already waiting for approval. Resolve the existing approval card instead of dropping it again."
        } else {
            "This ticket already has an active worker. Open it in Engineering instead of starting a second one."
        };
        let outcome = Outcome {
            started: false,
            state: "already_running",
            kind: Some(kind),
            message: Some(message.into()),
            error: None,
            workstream_id: Some(active.workstream_id),
            ..Outcome::default()
        };
        attempt.record(reach, &outcome).await?;
        return Ok(outcome);
    }

    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(db).await?;
    let autonomy = planning_settings_from(&configuration.unwrap_or(Value::Null)).autonomy;

    let mut unplaced_delivery: Option<Value> = None;
    if kind == "feature" && !overrides.from_workflow {
        let mut conn = db.acquire().await?;
        let source_node_id = workflow_entry_node_id(&mut conn, &project_id).await?;
        drop(conn);
        let mut payload = json!({ "taskId": task_id, "actorId": actor, "trigger": trigger });
        if let Some(repo_id) = &overrides.repo_id {
            payload["repoId"] = json!(repo_id);
        }
        if let Some(objective) = &overrides.objective {
            payload["objective"] = json!(objective);
        }
        let event = WorkflowEvent { project_id: project_id.clone(), kind: "ticket.ready".into(), source_node_id, payload };
        let delivered = deliver_workflow_event(reach, None, &event).await?;
        unplaced_delivery = delivered.unplaced.clone();
        match discovery_gate(&delivered) {
            Gate::Stop(error) => return attempt.refuse(reach, error).await,
            Gate::Pending(message) => return Ok(Outcome { held: true, ..attempt.refuse(reach, message).await? }),
            Gate::Start { repo_id } => {
                overrides.from_workflow = true;
                if repo_id.is_some() {
                    overrides.repo_id = repo_id;
                }
            }
            Gate::Passthrough => {}
        }
    }

    if kind == "design" {
        let running: Option<String> = sqlx::query_scalar(
            "select e.id from chat_turns e join design_reviews r on r.id = e.review_id
              where r.project_task_id = $1 and e.status in ('queued','running') limit 1",
        )
        .bind(task_id)
        .fetch_optional(db)
        .await?;
        if running.is_some() {
            let message = "A design stage is already running for this ticket. Open Design to follow it instead of starting another.";
            let outcome = Outcome {
                started: false,
                state: "already_running",
                kind: Some(kind),
                message: Some(message.into()),
                ..Outcome::default()
            };
            attempt.record(reach, &outcome).await?;
            return Ok(outcome);
        }
        let offered = json!({ "taskId": task_id, "projectId": project_id, "actorId": actor, "trigger": trigger, "start": true });
        if crate::domain::workflow_dispatch::offer_to_own_nodes(reach, &project_id, "design.requested", &offered, &["design", "canvas"]).await?.is_some() {
            let outcome = Outcome { started: true, state: "started", kind: Some(kind), message: Some("Design was handed to this project's own design node.".into()), ..Outcome::default() };
            attempt.record(reach, &outcome).await?;
            return Ok(outcome);
        }
        if let Some(full) = capacity_refusal(reach).await? {
            return attempt.refuse(reach, full).await;
        }
        let hub = reach.hub.ok_or_else(|| anyhow!("The worker hub is not running"))?;
        let design = crate::domain::design_commands::Design::of(hub, reach.data_dir);
        let input = DesignTicketStart { task_id: task_id.to_string(), harness: None, notes: String::new() };
        if let Err(error) = crate::domain::design_commands::start_design_ticket(&design, &input).await? {
            return attempt.refuse(reach, error).await;
        }
        let outcome = Outcome {
            started: true,
            state: "started",
            kind: Some(kind),
            message: Some("Design started. Open Design to review the output.".into()),
            ..Outcome::default()
        };
        attempt.record(reach, &outcome).await?;
        return Ok(outcome);
    }

    let mut conn = db.acquire().await?;
    let block = design_block(&mut conn, &task).await?;
    drop(conn);
    if let Some(block) = block {
        return attempt.refuse(reach, block.message()).await;
    }
    if let Some(error) = discovery_start_block(&row) {
        return attempt.refuse(reach, error).await;
    }
    if !overrides.replaces_worker {
        if let Some(full) = capacity_refusal(reach).await? {
            return attempt.refuse(reach, full).await;
        }
    }

    let source = row.get("external_source").and_then(Value::as_str).filter(|source| !source.is_empty());
    let tracker = reach.host.tracker_for_task(source).await.map_err(|err| anyhow!(err.message))?;
    if let Some(tracker) = &tracker {
        let config: Option<Value> = sqlx::query_scalar(
            "select config from project_integrations where project_id = $1 and provider = $2 and enabled = true order by created_at asc limit 1",
        )
        .bind(&project_id)
        .bind(&tracker.provider)
        .fetch_optional(db)
        .await?;
        if let Some(config) = config {
            let call = |method: &'static str, args: Vec<Value>| reach.host.tracker_call(&tracker.provider, method, args, TrackerCall::default());
            let parsed = call("parseConfig", vec![crate::db::stored_json(&config)]).await.map_err(|err| anyhow!(err.message))?;
            if call("autoStart", vec![parsed]).await.map_err(|err| anyhow!(err.message))? == Value::Bool(false) {
                return attempt.refuse(reach, format!("Automatic start is disabled for this project's {} integration.", tracker.label)).await;
            }
        }
        let claimed = reach
            .host
            .tracker_call(&tracker.provider, "claim", vec![json!(task_id), json!({})], TrackerCall { notify: true })
            .await
            .map_err(|err| anyhow!(err.message))?;
        if claimed["notified"] == Value::Bool(true) {
            board_changed(reach).await?;
        }
        let claim = &claimed["result"];
        if claim.is_object() && claim["ok"] != Value::Bool(true) && claim["required"] == Value::Bool(true) {
            let error = js::to_string(claim.get("error")).filter(|error| !error.is_empty()).unwrap_or_else(|| format!("{} could not be claimed.", tracker.ticket_noun));
            return attempt.refuse(reach, error).await;
        }
    }

    let settled_objective = overrides.objective.as_deref().map(js::trim).filter(|objective| !objective.is_empty()).map(str::to_string);
    let create = match overrides.request.take() {
        Some(request) => TaskCreate {
            project_id: project_id.clone(),
            repo_id: overrides.repo_id.clone().or(request.repo_id.clone()),
            objective: settled_objective.unwrap_or_else(|| request.objective.clone()),
            project_task_id: Some(task_id.to_string()),
            investigation: false,
            ticket: false,
            ..request
        },
        None => TaskCreate {
            project_id: project_id.clone(),
            repo_id: overrides.repo_id.clone(),
            title: js::to_string(row.get("title").filter(|value| !value.is_null())).unwrap_or_default(),
            objective: settled_objective.unwrap_or_else(|| js::to_string(row.get("objective").filter(|value| !value.is_null())).unwrap_or_default()),
            risk: Risk::Low,
            adapter: None,
            model: None,
            profile_id: None,
            requires_approval: Some(board_start_requires_approval(match autonomy {
                PlanningAutonomy::Delegate => "delegate",
                PlanningAutonomy::Board => "board",
                PlanningAutonomy::Review => "review",
            })),
            attachments: Vec::new(),
            project_task_id: Some(task_id.to_string()),
            investigation: false,
            runtime_id: None,
            ticket: false,
        },
    };
    let created = match tasks::create_task(reach, &create, actor).await? {
        Ok(created) => created,
        Err(error) => {
            let error = if error.is_empty() { "The worker could not be started.".to_string() } else { error };
            return attempt.refuse(reach, error).await;
        }
    };
    let workstream_id = created.get("workstreamId").and_then(Value::as_str).map(str::to_string);
    let requires_approval = created.get("requiresApproval").and_then(Value::as_bool).unwrap_or(create.requires_approval == Some(true));
    if let (Some(workstream_id), Some(record)) = (&workstream_id, &unplaced_delivery) {
        let mut conn = db.acquire().await?;
        if let Err(err) = crate::domain::workflow_dispatch::record_delivery(&mut conn, workstream_id, record).await {
            eprintln!("[server] could not record the ticket.ready delivery on {workstream_id}: {err:#}");
        }
    }
    let approval_id: Option<String> = match (&workstream_id, requires_approval) {
        (Some(workstream_id), true) => {
            sqlx::query_scalar(
                "select a.id from approvals a join runs r on r.id = a.run_id
                  where r.workstream_id = $1 and a.action = 'execute' and a.status = 'pending'
                  order by a.requested_at desc limit 1",
            )
            .bind(workstream_id)
            .fetch_optional(db)
            .await?
        }
        _ => None,
    };
    let investigates = investigation_due(db, &row).await?.is_some();
    let message = format!(
        "{}{}",
        if requires_approval {
            "Approval requested. The worker starts once the approval card is approved."
        } else {
            "Ticket claimed and an agent was started for this card."
        },
        if investigates { format!(" {INVESTIGATION_START_NOTE}") } else { String::new() }
    );
    let state = if requires_approval { "approval" } else { "started" };
    if let Some(workstream_id) = &workstream_id {
        let mut payload = json!({
            "projectTaskId": task_id,
            "projectId": project_id,
            "trigger": trigger,
            "mode": if requires_approval { "approval" } else { "workstream" },
            "message": message,
        });
        if let Some(approval_id) = &approval_id {
            payload["approvalId"] = json!(approval_id);
        }
        let mut tx = db.begin().await?;
        store::append_workstream(&mut tx, workstream_id, &[("project_task.started", payload)], actor).await?;
        tx.commit().await?;
    }
    let outcome = Outcome {
        started: true,
        state,
        kind: Some(kind),
        message: Some(message),
        error: None,
        workstream_id,
        approval_id,
        requires_approval: Some(requires_approval),
        created: Some(created),
        ..Outcome::default()
    };
    attempt.record(reach, &outcome).await?;
    Ok(outcome)
}

/// A split waiting on the user or recorded, or options awaiting a choice, never start a worker.
pub fn discovery_start_block(row: &Map<String, Value>) -> Option<&'static str> {
    match discovery_from_row(row)?.status.as_str() {
        "split_proposed" => Some(
            "Discovery recommends splitting this ticket and is waiting on you. Split it, adjust the split or accept the risk before starting a worker.",
        ),
        "split_recorded" => Some("This ticket was split into work packages. Start one of the packages instead."),
        "options_proposed" => {
            Some("Discovery found materially different approaches and is waiting for your choice. Choose one on the ticket before starting a worker.")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successor_started_waits_for_approval_or_is_held_by_discovery_else_says_why_not() {
        let started = |state: &'static str, held: bool, error: Option<&str>| Outcome { state, held, error: error.map(str::to_string), ..Outcome::default() }.not_started();
        assert_eq!(started("started", false, None), None);
        assert_eq!(started("approval", false, None), None);
        assert_eq!(started("refused", true, Some("Discovery is inspecting this package.")), None);
        assert_eq!(started("refused", false, Some("All 2 agent slots are busy.")).as_deref(), Some("All 2 agent slots are busy."));
        let running = Outcome { state: "already_running", message: Some("This ticket already has an active worker.".into()), ..Outcome::default() };
        assert_eq!(running.not_started().as_deref(), Some("This ticket already has an active worker."));
        assert_eq!(started("refused", false, None).as_deref(), Some("The worker could not be started."));
    }
}
