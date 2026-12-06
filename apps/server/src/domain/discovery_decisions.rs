//! A person decides on what discovery found, with the plugin host and the
//! worker hub both Rust: `projectTask.decideDiscovery` (split the ticket or
//! accept the risk) and `projectTask.chooseDiscoveryOption` (one of the
//! approaches, or their own), and the Project Lead acting on a split
//! (`work.state_changed`). Port of `decideDiscovery` and
//! `chooseDiscoveryOption` in `apps/plugin-host/src/domain/discovery.ts` and of
//! `decideProjectTaskDiscovery`, `chooseProjectTaskDiscoveryOption` and
//! `answerDiscoveryChoice` of `CommandService`, which keep them for their
//! TypeScript callers.
//!
//! Messaging a workstream (the chat engine) is still asked of the TypeScript
//! API over the worker hub's link.

use anyhow::Result;
use autopilot_contracts::commands::{parse_command, CommandInput, ProjectTaskChooseDiscoveryOption, ProjectTaskDecideDiscovery};
use autopilot_contracts::discovery::{
    discovery_choice, discovery_choice_brief, discovery_choice_line, discovery_choice_problem, discovery_state_label, DiscoveryPackage,
    ProjectTaskDiscovery, ProjectTaskDiscoveryDecision, DISCOVERY_CHOICE_ACTION, DISCOVERY_OPEN_STATUSES,
};
use autopilot_contracts::events::DiscoveryDecisionKind;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::Row;

use crate::domain::board_start::{start_project_task, Overrides};
use crate::domain::discovery::discovery_from_row;
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::{board_commands, store, workstream_lifecycle};
use crate::stream;

/// How a split's packages become tickets.
pub enum Packages<'a> {
    /// `projectTask.create`, as a person's decision makes them.
    Command,
    /// The Project Lead's own rows, each naming its repository.
    Lead { project_id: &'a str },
}

/// What `decideDiscovery` answers.
pub struct Decided {
    pub discovery: ProjectTaskDiscovery,
    pub message: String,
    pub workstream_id: Option<String>,
    pub split: bool,
}

/// `discoveryDecisionBlock`.
pub(crate) fn decision_block(discovery: Option<&ProjectTaskDiscovery>, split: bool) -> Option<String> {
    let Some(discovery) = discovery else { return Some("This ticket has no discovery to decide.".into()) };
    match discovery.status.as_str() {
        "blocked" => Some("Discovery is blocked on missing access, so there is nothing to decide yet. Supply the access and start the ticket again.".into()),
        "needs_human" => split.then(|| {
            "Discovery proposed no split on this ticket. Proceed anyway (accept the risk), or start the ticket again to re-run discovery.".into()
        }),
        "split_proposed" => None,
        _ => Some(format!("There is no split decision open on this ticket ({}).", discovery.label)),
    }
}

fn settled(mut discovery: ProjectTaskDiscovery, status: &str, at: &str) -> ProjectTaskDiscovery {
    discovery.status = status.to_string();
    discovery.updated_at = at.to_string();
    discovery.label = discovery_state_label(status).unwrap_or("undefined").to_string();
    discovery.open = DISCOVERY_OPEN_STATUSES.contains(&status);
    discovery
}

pub(crate) async fn save(reach: &Reach<'_>, task_id: &str, discovery: &ProjectTaskDiscovery) -> Result<()> {
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(task_id).bind(discovery.stored()).execute(reach.db).await?;
    Ok(())
}

async fn create_package(reach: &Reach<'_>, packages: &Packages<'_>, task: &Map<String, Value>, package: &DiscoveryPackage) -> Result<Option<String>> {
    let text = |key: &str| js::to_string(task.get(key).filter(|value| !value.is_null())).unwrap_or_default();
    match packages {
        Packages::Command => {
            let objective = format!(
                "{}\n\nRisk this package removes: {}\n\nSplit from \"{}\" ({}) after discovery.",
                package.title,
                package.risk,
                text("title"),
                text("id")
            );
            let payload = json!({ "projectId": text("project_id"), "title": package.title, "objective": objective, "status": "backlog", "kind": "feature", "needsDesign": false });
            let Ok(CommandInput::ProjectTaskCreate(input)) = parse_command("projectTask.create", Some(&payload)) else { return Ok(None) };
            Ok(board_commands::create_project_task(reach, &input).await?.ok().and_then(|created| created["taskId"].as_str().map(str::to_string)))
        }
        Packages::Lead { project_id } => {
            let id = new_id("ptask");
            let order: i32 =
                sqlx::query_scalar("select (coalesce(max(sort_order), 0) + 1)::int from project_tasks where project_id = $1 and status = 'backlog'")
                    .bind(project_id)
                    .fetch_one(reach.db)
                    .await?;
            let repo = package.repo_name.as_deref().filter(|name| !name.is_empty()).map(|name| format!("\n\nRepository: {name}")).unwrap_or_default();
            let objective = format!(
                "{}\n\nRisk this package removes: {}{repo}\n\nSplit from \"{}\" ({}) after discovery.",
                package.title,
                package.risk,
                text("title"),
                text("id")
            );
            sqlx::query("insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values ($1,$2,$3,$4,'backlog',$5,'feature')")
                .bind(&id)
                .bind(project_id)
                .bind(&package.title)
                .bind(objective)
                .bind(order)
                .execute(reach.db)
                .await?;
            Ok(Some(id))
        }
    }
}

/// `decideDiscovery`: a split creates the packages as backlog tickets and
/// starts nothing; accepting the risk records the risks accepted. The
/// caller starts the work for an accepted risk.
pub async fn decide_discovery(
    reach: &Reach<'_>,
    task_id: &str,
    split: bool,
    requested: Vec<DiscoveryPackage>,
    actor: &str,
    packages: Packages<'_>,
) -> Result<Result<Decided, String>> {
    let Some(task) = sqlx::query("select * from project_tasks where id = $1").bind(task_id).fetch_optional(reach.db).await? else {
        return Ok(Err("Unknown planning task".into()));
    };
    let task = crate::db::node_row(&task);
    let current = discovery_from_row(&task);
    if let Some(blocked) = decision_block(current.as_ref(), split) {
        return Ok(Err(blocked));
    }
    let discovery = current.expect("an open decision has a discovery");
    let decided_at = js::now_iso();
    let workstream_id = discovery.workstream_id.clone();
    let (decision, status, packages_kept) = if split {
        let chosen = if requested.is_empty() { discovery.packages.clone() } else { requested };
        if chosen.len() < 2 {
            return Ok(Err("A split needs at least two work packages.".into()));
        }
        let mut created = Vec::new();
        for package in &chosen {
            match create_package(reach, &packages, &task, package).await? {
                Some(id) => created.push(id),
                None => return Ok(Err(format!("The work package \"{}\" could not be created.", package.title))),
            }
        }
        let decision = ProjectTaskDiscoveryDecision {
            kind: "split".into(),
            decided_by: actor.into(),
            decided_at: decided_at.clone(),
            accepted: Vec::new(),
            packages: chosen.clone(),
            created_task_ids: created,
        };
        (decision, "split_recorded", chosen)
    } else {
        let mut accepted: Vec<String> = Vec::new();
        for risk in discovery.risks.iter().chain(discovery.packages.iter().map(|package| &package.risk)) {
            if !accepted.contains(risk) {
                accepted.push(risk.clone());
            }
        }
        let decision = ProjectTaskDiscoveryDecision {
            kind: "accept_risk".into(),
            decided_by: actor.into(),
            decided_at: decided_at.clone(),
            accepted,
            packages: Vec::new(),
            created_task_ids: Vec::new(),
        };
        let kept = discovery.packages.clone();
        (decision, "risk_accepted", kept)
    };
    let message = if split {
        format!(
            "Split recorded by {actor}. Created {}. The packages remain unstarted.",
            packages_kept.iter().map(|package| package.title.as_str()).collect::<Vec<_>>().join(" and ")
        )
    } else {
        let accepted = if decision.accepted.is_empty() { "no specific risk named".to_string() } else { decision.accepted.join("; ") };
        format!("Risk accepted by {actor}: {accepted}. Continuing implementation.")
    };
    let mut next = settled(discovery, status, &decided_at);
    next.packages = packages_kept;
    next.decision = Some(decision);
    save(reach, task_id, &next).await?;
    Ok(Ok(Decided { discovery: next, message, workstream_id, split }))
}

impl Decided {
    /// `DiscoveryDecisionResult`, as a workflow handler answers it.
    pub fn to_value(&self) -> Value {
        json!({
            "ok": true,
            "discovery": self.discovery,
            "message": self.message,
            "workstreamId": self.workstream_id,
            "kind": if self.split { "split" } else { "accept_risk" },
        })
    }
}

pub(crate) async fn hints(reach: &Reach<'_>, kinds: &[StreamHintKind]) -> Result<()> {
    let mut conn = reach.db.acquire().await?;
    for kind in kinds {
        stream::publish_hint(&mut conn, *kind).await?;
    }
    Ok(())
}

pub(crate) async fn append(reach: &Reach<'_>, workstream_id: &str, events: &[(&str, Value)], actor: &str) -> Result<()> {
    let mut tx = reach.db.begin().await?;
    store::append_workstream(&mut tx, workstream_id, events, actor).await?;
    tx.commit().await?;
    Ok(())
}

/// The board's start after a person decided on discovery's result: straight to engineering.
async fn start_after(reach: &Reach<'_>, task_id: &str, actor: &str) -> Result<Value> {
    let overrides = Overrides { from_workflow: true, ..Overrides::default() };
    let mut result = Map::new();
    result.insert("taskId".into(), json!(task_id));
    match start_project_task(reach, task_id, actor, "discovery", overrides).await? {
        Ok(Value::Object(started)) => result.extend(started),
        Ok(_) => {}
        Err(error) => {
            result.insert("startError".into(), json!(error));
        }
    }
    Ok(Value::Object(result))
}

/// `projectTask.decideDiscovery`.
pub async fn decide(reach: &Reach<'_>, payload: &ProjectTaskDecideDiscovery, actor: &str) -> Result<Result<Value, String>> {
    let db = reach.db;
    let task = sqlx::query("select * from project_tasks where id = $1").bind(&payload.task_id).fetch_optional(db).await?;
    let current = task.as_ref().map(crate::db::node_row).and_then(|row| discovery_from_row(&row));
    if let Some(workstream_id) = current.as_ref().filter(|current| current.status == "split_proposed").and_then(|current| current.workstream_id.clone()) {
        let live: Option<i32> = sqlx::query_scalar("select 1 from runs where workstream_id = $1 and status in ('queued','leased','running','recovering') limit 1")
            .bind(&workstream_id)
            .fetch_optional(db)
            .await?;
        if live.is_some() {
            return Ok(Err("The discovery run is still finishing. Decide once it stops; nothing is implemented in the meantime.".into()));
        }
    }
    let decided_by = if actor.starts_with("planning:") { "Project manager" } else { actor };
    let split = payload.decision == DiscoveryDecisionKind::Split;
    let requested = payload.packages.iter().map(|package| DiscoveryPackage { title: package.title.clone(), risk: package.risk.clone(), repo_id: None, repo_name: None }).collect();
    let decided = match decide_discovery(reach, &payload.task_id, split, requested, decided_by, Packages::Command).await? {
        Ok(decided) => decided,
        Err(error) => return Ok(Err(error)),
    };
    if let Some(workstream_id) = &decided.workstream_id {
        let kind = if split { "split" } else { "accept_risk" };
        append(reach, workstream_id, &[("discovery.decided", json!({ "projectTaskId": payload.task_id, "decision": kind, "message": decided.message }))], actor).await?;
        let archived: Option<bool> = sqlx::query_scalar("select archived from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await?;
        if archived == Some(false) {
            if let Err(error) = workstream_lifecycle::archive(reach, workstream_id, actor, "closed after its discovery decision", None).await? {
                return Ok(Err(error));
            }
        }
    }
    let others: Vec<String> = sqlx::query_scalar("select id from workstreams where project_task_id = $1 and id <> $2")
        .bind(&payload.task_id)
        .bind(decided.workstream_id.as_deref().unwrap_or(""))
        .fetch_all(db)
        .await?;
    for other in others {
        append(reach, &other, &[("attention.resolved", json!({ "dedupeKey": format!("discovery:{}", payload.task_id) }))], actor).await?;
    }
    hints(reach, &[StreamHintKind::Board, StreamHintKind::Projects]).await?;
    if split {
        return Ok(Ok(json!({ "taskId": payload.task_id })));
    }
    Ok(Ok(start_after(reach, &payload.task_id, actor).await?))
}

/// `chooseDiscoveryOption`: the choice settles discovery on the ticket; the caller tells the run.
async fn choose_option(reach: &Reach<'_>, task_id: &str, option: Option<i64>, text: Option<&str>, actor: &str) -> Result<Result<(ProjectTaskDiscovery, String), String>> {
    let task = sqlx::query("select * from project_tasks where id = $1").bind(task_id).fetch_optional(reach.db).await?;
    let current = task.as_ref().map(crate::db::node_row).and_then(|row| discovery_from_row(&row));
    let current = match current {
        None => return Ok(Err("This ticket has no discovery to choose on.".into())),
        Some(current) if current.status != "options_proposed" => {
            return Ok(Err(format!("There is no choice of approach open on this ticket ({}).", current.label)));
        }
        Some(current) => current,
    };
    if let Some(problem) = discovery_choice_problem(&current.options, option, text) {
        return Ok(Err(problem));
    }
    let at = js::now_iso();
    let choice = discovery_choice(&current.options, option, text, actor, &at);
    let line = discovery_choice_line(choice.option.map(|option| option.to_string()).as_deref(), &choice.title, &choice.text);
    let mut next = settled(current, "option_chosen", &at);
    next.choice = Some(choice);
    save(reach, task_id, &next).await?;
    Ok(Ok((next, format!("Discovery · You chose {line}. The agent continues with it."))))
}

/// `discoveryChoiceAnswer` for an approved choice: what the agent is told.
fn choice_answer(discovery: &ProjectTaskDiscovery, note: Option<&str>) -> String {
    match &discovery.choice {
        Some(choice) => discovery_choice_brief(&discovery.options, &discovery.constraints, choice.option.map(|option| option as f64), &choice.text),
        None => {
            let said = note.map(|note| format!("\n\nThe user said: {note}")).unwrap_or_default();
            format!("The user did not choose an approach.{said}\n\nStop now: nothing is implemented until an approach is chosen.")
        }
    }
}

/// Continue the work in a workstream with the user's message (`messageToWorkstream`, the chat engine's).
pub(crate) async fn message_workstream(reach: &Reach<'_>, workstream_id: &str, text: &str, actor: &str) -> Result<Result<(), String>> {
    let sent = Box::pin(crate::domain::board_start::execute_command(reach, "workstream.message", json!({ "workstreamId": workstream_id, "text": text }), actor)).await?;
    Ok(if sent["ok"] == Value::Bool(true) { Ok(()) } else { Err(js::to_string(sent.get("error")).unwrap_or_default()) })
}

/// `answerDiscoveryChoice`: the user answered the choice its run waits on.
/// An approved choice settles discovery on the ticket; when the run ended
/// without it, the choice continues the work as the user's message.
pub(crate) async fn answer_choice(
    reach: &Reach<'_>,
    approval: &sqlx::postgres::PgRow,
    approved: bool,
    note: Option<&str>,
    option: Option<i64>,
    actor: &str,
) -> Result<Result<(), String>> {
    let approval_id: String = approval.try_get("id")?;
    let workstream_id: String = approval.try_get("workstream_id")?;
    let scope = crate::db::stored_json(&approval.try_get::<Option<Value>, _>("scope")?.unwrap_or(Value::Null));
    let Some(task_id) = scope.get("projectTaskId").and_then(Value::as_str).map(str::to_string) else {
        return Ok(Err("This choice names no ticket".into()));
    };
    let mut recorded = None;
    let mut chosen = None;
    if approved {
        let (discovery, message) = match choose_option(reach, &task_id, option, note, actor).await? {
            Ok(chosen) => chosen,
            Err(error) => return Ok(Err(error)),
        };
        chosen = Some(choice_answer(&discovery, note));
        recorded = Some(json!({ "projectTaskId": task_id, "status": discovery.status, "message": message }));
    }
    let decision = if approved { "approved" } else { "denied" };
    sqlx::query("update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1")
        .bind(&approval_id)
        .bind(decision)
        .bind(note)
        .bind(actor)
        .execute(reach.db)
        .await?;
    let mut resolved = json!({ "approvalId": approval_id, "decision": decision });
    if let Some(note) = note {
        resolved["note"] = json!(note);
    }
    if let Some(option) = option.filter(|option| *option != 0) {
        resolved["option"] = json!(option);
    }
    let mut events = vec![("approval.resolved", resolved)];
    events.extend(recorded.map(|recorded| ("discovery.recorded", recorded)));
    append(reach, &workstream_id, &events, actor).await?;
    hints(reach, &[StreamHintKind::Board]).await?;
    let run_id: Option<String> = approval.try_get("run_id")?;
    let status: Option<String> = match run_id {
        Some(run_id) => sqlx::query_scalar("select status from runs where id = $1").bind(run_id).fetch_optional(reach.db).await?,
        None => None,
    };
    match chosen {
        Some(chosen) if !crate::domain::agent_tools::run_is_live(status.as_deref()) => message_workstream(reach, &workstream_id, &chosen, actor).await,
        _ => Ok(Ok(())),
    }
}

/// `projectTask.chooseDiscoveryOption`.
pub async fn choose(reach: &Reach<'_>, payload: &ProjectTaskChooseDiscoveryOption, actor: &str) -> Result<Result<Value, String>> {
    let note = payload.text.as_deref().map(js::trim).filter(|text| !text.is_empty());
    let waiting = sqlx::query(
        "select * from approvals where action = $1 and status = 'pending' and scope->>'projectTaskId' = $2 order by requested_at desc limit 1",
    )
    .bind(DISCOVERY_CHOICE_ACTION)
    .bind(&payload.task_id)
    .fetch_optional(reach.db)
    .await?;
    if let Some(waiting) = waiting {
        if let Err(error) = answer_choice(reach, &waiting, true, note, payload.option, actor).await? {
            return Ok(Err(error));
        }
        let workstream_id: String = waiting.try_get("workstream_id")?;
        return Ok(Ok(json!({ "taskId": payload.task_id, "workstreamId": workstream_id })));
    }
    let (discovery, message) = match choose_option(reach, &payload.task_id, payload.option, note, actor).await? {
        Ok(chosen) => chosen,
        Err(error) => return Ok(Err(error)),
    };
    if let Some(workstream_id) = discovery.workstream_id.clone() {
        let recorded = json!({ "projectTaskId": payload.task_id, "status": discovery.status, "message": message });
        append(reach, &workstream_id, &[("discovery.recorded", recorded)], actor).await?;
        hints(reach, &[StreamHintKind::Board]).await?;
        if let Err(error) = message_workstream(reach, &workstream_id, &choice_answer(&discovery, note), actor).await? {
            return Ok(Err(error));
        }
        return Ok(Ok(json!({ "taskId": payload.task_id, "workstreamId": workstream_id })));
    }
    hints(reach, &[StreamHintKind::Board, StreamHintKind::Projects]).await?;
    Ok(Ok(start_after(reach, &payload.task_id, actor).await?))
}
