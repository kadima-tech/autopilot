//! The discovery plugin (`autopilot.discovery`): queues a discovery turn on `ticket.ready` and emits the computed verdict; it never starts a worker or creates child tickets.

use anyhow::Result;
use autopilot_contracts::discovery::{ticket_is_bug, user_constraints, DISCOVERY_ITEM_MAX};
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use super::discovery_assess::{assess_discovery, finding, DiscoveryOutcome, DISCOVERY_AGENT, DISCOVERY_INSTRUCTIONS};
use super::native::{project_node, NativeBinding, NativePlugin, WorkflowCall};
use crate::domain::hosted_commands::Reach;
use crate::domain::workflow_dispatch::{deliver_workflow_event_on, Delivered, WorkflowEvent};

pub const DISCOVERY_PLUGIN_ID: &str = "autopilot.discovery";
/// Discovery failing, not discovery asking.
const TURN_FAILED: &str = "turn_failed";
const PENDING: &str = "Discovery is inspecting this package. Engineering starts when it finishes.";
const DEPENDENCIES_MAX: usize = 20;
/// A result is sent back to the worker this many times before a person is asked.
const ATTEMPTS_MAX: u32 = 2;
const UNAVAILABLE_MID: &str = " could not be provided: ";

/// The error a turn fails with when a repository could not be put in its workspace; `repository_unavailable_in` reads it back.
pub fn repository_unavailable(name: &str, reason: &str) -> String {
    format!("Repository {name}{UNAVAILABLE_MID}{reason}")
}

fn repository_unavailable_in(error: &str) -> Option<(&str, &str)> {
    error.strip_prefix("Repository ")?.split_once(UNAVAILABLE_MID)
}

fn status_of(verdict: &str) -> &'static str {
    match verdict {
        "ready" => "proceed",
        "split" => "split_proposed",
        "options" => "options_proposed",
        "blocked" => "blocked",
        _ => "needs_human",
    }
}

/// Each field as given; `assess_discovery` checks them.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ObserveInput {
    pub repo_id: Option<String>,
    pub touches: Option<Value>,
    pub proposal: Option<Value>,
    pub questions: Option<Vec<String>>,
    pub gaps: Option<Value>,
    pub dependencies: Option<Vec<Value>>,
    pub signals: Option<Vec<Value>>,
    pub reproduction: Option<Value>,
    pub options: Option<Value>,
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

pub fn observe_input(payload: &Value) -> ObserveInput {
    let array = |key: &str| payload.get(key).filter(|value| value.is_array()).cloned();
    let reproduction = payload.get("reproduction").filter(|value| value.is_object()).filter(|reproduction| {
        ["how", "command", "observed"].iter().all(|key| reproduction.get(key).is_some_and(Value::is_string))
    });
    ObserveInput {
        repo_id: payload.get("repoId").and_then(Value::as_str).map(js::trim).filter(|id| !id.is_empty()).map(str::to_string),
        touches: array("touches"),
        proposal: payload.get("proposal").filter(|value| value.is_object()).cloned(),
        questions: payload.get("questions").filter(|value| value.is_array()).map(strings),
        gaps: array("gaps"),
        dependencies: array("dependencies").and_then(|value| value.as_array().cloned()),
        signals: array("signals").and_then(|value| value.as_array().cloned()),
        reproduction: reproduction.map(|reproduction| {
            json!({
                "how": reproduction["how"],
                "target": reproduction.get("target").filter(|target| target.is_string()).cloned().unwrap_or(Value::Null),
                "command": reproduction["command"],
                "observed": reproduction["observed"],
            })
        }),
        options: None,
    }
}

pub fn found_input(found: &Map<String, Value>) -> ObserveInput {
    let array = |key: &str| found.get(key).filter(|value| value.is_array()).cloned();
    ObserveInput {
        repo_id: found.get("repoId").and_then(Value::as_str).map(str::to_string),
        touches: array("touches"),
        proposal: found.get("proposal").filter(|value| value.is_object()).cloned(),
        questions: found.get("questions").filter(|value| value.is_array()).map(strings),
        gaps: array("gaps"),
        dependencies: array("dependencies").and_then(|value| value.as_array().cloned()),
        signals: array("signals").and_then(|value| value.as_array().cloned()),
        reproduction: found.get("reproduction").filter(|value| value.is_object()).cloned(),
        options: array("options"),
    }
}

/// From `project_tasks.discovery.reproduction`.
fn stored_reproduction(stored: Option<&Value>) -> Option<Value> {
    let reproduction = stored?.get("reproduction")?.as_object()?;
    let how = reproduction.get("how").and_then(Value::as_str).filter(|how| matches!(*how, "investigate" | "tool" | "test"))?;
    let command = reproduction.get("command").and_then(Value::as_str)?;
    let before = reproduction.get("before").and_then(Value::as_str)?;
    Some(json!({ "how": how, "target": reproduction.get("target").filter(|target| target.is_string()), "command": command, "observed": before }))
}

fn row_text(row: &Map<String, Value>, key: &str) -> String {
    row.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn object(value: Option<&Value>) -> Option<Value> {
    match value? {
        Value::String(text) => serde_json::from_str::<Value>(text).ok().filter(Value::is_object),
        value if value.is_object() => Some(value.clone()),
        _ => None,
    }
}

async fn design_of(db: &PgPool, task: &sqlx::postgres::PgRow, row: &Map<String, Value>) -> Result<Value> {
    if row_text(row, "kind") == "design" {
        return Ok(json!({ "status": "not_required" }));
    }
    if !crate::domain::project_task_start::design_skip_from_row(row).is_null() {
        return Ok(json!({ "status": "skipped" }));
    }
    let mut conn = db.acquire().await?;
    if let Some(block) = crate::domain::project_task_start::design_block(&mut conn, task).await? {
        return Ok(json!({ "status": "in_progress", "designTaskId": block.design_task_id, "designTaskTitle": block.design_task_title, "stage": block.stage }));
    }
    let needs = row.get("needs_design") == Some(&Value::Bool(true));
    let spec = !row_text(row, "design_spec_version_id").is_empty();
    Ok(json!({ "status": if needs && !spec { "missing" } else if spec || needs { "approved" } else { "not_required" } }))
}

/// CI and contract signals come only from `signals`; a repository with none is `none`, which does not block.
pub async fn observe_package(db: &PgPool, project_id: &str, task_id: &str, input: &ObserveInput) -> Result<Result<Value, String>> {
    let Some(task) = sqlx::query("select * from project_tasks where id = $1 and project_id = $2").bind(task_id).bind(project_id).fetch_optional(db).await? else {
        return Ok(Err("This project has no ticket with that id.".into()));
    };
    let row = crate::db::node_row(&task);
    let repos = sqlx::query("select id, name from repos where project_id = $1 order by sort_order asc, created_at asc").bind(project_id).fetch_all(db).await?;
    let work = sqlx::query("select id, title, project_task_id, repo_id, status from workstreams where project_id = $1 and archived = false and kind in ('work', 'investigation')")
        .bind(project_id)
        .fetch_all(db)
        .await?;
    let others = sqlx::query(
        "select id, title from project_tasks where project_id = $1 and id <> $2 and kind <> 'design' and status in ('in_progress', 'in_review')",
    )
    .bind(project_id)
    .bind(task_id)
    .fetch_all(db)
    .await?;
    let text = |row: &sqlx::postgres::PgRow, key: &str| row.try_get::<Option<String>, _>(key).ok().flatten().unwrap_or_default();
    let or_id = |row: &sqlx::postgres::PgRow, key: &str| Some(text(row, key)).filter(|value| !value.is_empty()).unwrap_or_else(|| text(row, "id"));

    let metadata = object(row.get("external_metadata"));
    let bug = ticket_is_bug(metadata.as_ref().and_then(|metadata| metadata.get("labels")), row.get("objective"));
    let kind = if row_text(&row, "kind") == "design" { "design" } else { "engineering" };
    let stored = object(row.get("discovery"));
    let design = design_of(db, &task, &row).await?;

    let active = |row: &sqlx::postgres::PgRow| ACTIVE_WORKSTREAM_STATUSES.contains(&text(row, "status").as_str());
    let mut conflicts: Vec<Value> = Vec::new();
    for item in work.iter().filter(|item| text(item, "project_task_id") == task_id && active(item)) {
        let title = text(item, "title");
        conflicts.push(json!({
            "id": text(item, "id"),
            "title": or_id(item, "title"),
            "kind": "same_ticket",
            "repoId": Some(text(item, "repo_id")).filter(|id| !id.is_empty()),
            "summary": format!("{} is already working this ticket.", if title.is_empty() { "A worker" } else { &title }),
        }));
    }
    if let Some(named) = &input.repo_id {
        for item in work.iter().filter(|item| text(item, "project_task_id") != task_id && active(item) && &text(item, "repo_id") == named) {
            let title = text(item, "title");
            conflicts.push(json!({
                "id": text(item, "id"),
                "title": or_id(item, "title"),
                "kind": "same_repo",
                "repoId": named,
                "summary": format!("{} is in flight in this repository.", if title.is_empty() { "Other work" } else { &title }),
            }));
        }
    }
    let mut dependencies: Vec<Value> = input.dependencies.clone().unwrap_or_default().into_iter().take(DEPENDENCIES_MAX).collect();
    for other in &others {
        let id = text(other, "id");
        if dependencies.len() >= DEPENDENCIES_MAX || dependencies.iter().any(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str())) {
            continue;
        }
        dependencies.push(json!({ "id": id, "title": or_id(other, "title"), "kind": "ticket", "blocks": false, "repoId": null }));
    }

    let names: Vec<String> = repos.iter().map(|repo| or_id(repo, "name")).collect();
    let listed = names.iter().take(12).cloned().collect::<Vec<_>>().join(", ");
    let more = if names.len() > 12 { format!(" and {} more", names.len() - 12) } else { String::new() };
    let plural = |count: usize, word: &str| format!("{count} {word}{}", if count == 1 { "" } else { "s" });
    let inspected = vec![
        if names.is_empty() { "no repositories in the project".to_string() } else { format!("repositories {listed}{more}") },
        format!("{} in progress", plural(others.len(), "other ticket")),
        plural(work.len(), "open workstream"),
    ];
    let signal_for = |repo_id: &str| input.signals.iter().flatten().find(|signal| signal.get("repoId").and_then(Value::as_str) == Some(repo_id));
    let repositories: Vec<Value> = repos
        .iter()
        .map(|repo| {
            let id = text(repo, "id");
            let signal = signal_for(&id);
            let field = |key: &str, fallback: Value| signal.and_then(|signal| signal.get(key)).filter(|value| !value.is_null()).cloned().unwrap_or(fallback);
            json!({
                "id": id,
                "name": or_id(repo, "name"),
                "read": field("read", json!("read")),
                "unreadReason": field("unreadReason", Value::Null),
                "ci": field("ci", json!("none")),
                "contracts": field("contracts", json!("none")),
            })
        })
        .collect();
    let objective = row_text(&row, "objective");
    let title = row_text(&row, "title");
    let summary = Some(js::trim(&objective).to_string()).filter(|text| !text.is_empty()).unwrap_or_else(|| js::trim(&title).to_string());
    Ok(Ok(json!({
        "package": {
            "id": task_id,
            "title": if title.is_empty() { task_id.to_string() } else { title },
            "objective": objective,
            "bug": bug,
            "kind": kind,
            "repoId": input.repo_id,
            "requestedRepoName": null,
        },
        "repositories": repositories,
        "inspected": inspected,
        "couldNotInspect": [],
        "summary": summary,
        "risks": [],
        "questions": input.questions.clone().unwrap_or_default(),
        "dependencies": dependencies,
        "conflicts": conflicts,
        "gaps": input.gaps.clone().unwrap_or(json!([])),
        "touches": input.touches.clone().unwrap_or(json!([])),
        "proposal": input.proposal.clone().unwrap_or(Value::Null),
        "design": design,
        "reproduction": input.reproduction.clone().or_else(|| stored_reproduction(stored.as_ref())).unwrap_or(Value::Null),
        "options": input.options.clone().unwrap_or(json!([])),
    })))
}

/// What `project_tasks.discovery` keeps.
pub fn stored_record(outcome: &DiscoveryOutcome, bug: bool, constraints: &[String], updated_at: &str) -> Value {
    let blocked = outcome.verdict == "blocked";
    let missing = blocked.then(|| outcome.blockers.iter().map(|item| item.unblock.clone().unwrap_or_else(|| item.summary.clone())).collect::<Vec<_>>().join(" "));
    let brief = outcome.brief.as_ref();
    let unread = |code: &str| matches!(code, "could_not_inspect" | "repo_unreadable" | "repo_not_read");
    let reproduction = brief.and_then(|brief| brief.reproduction.as_ref()).map(|reproduction| {
        json!({
            "how": reproduction.how,
            "target": reproduction.target.clone().filter(|target| !target.is_empty()),
            "command": reproduction.command,
            "before": reproduction.observed,
            "after": null,
            "provedAt": null,
        })
    });
    json!({
        "status": status_of(outcome.verdict),
        "inspected": brief.map(|brief| brief.inspected.clone()).unwrap_or_default(),
        "couldNotInspect": outcome.reasons.iter().filter(|item| unread(&item.code)).map(|item| item.summary.clone()).collect::<Vec<_>>(),
        "risks": brief.map(|brief| brief.risks.clone()).unwrap_or_else(|| outcome.blockers.iter().map(|item| item.summary.clone()).collect()),
        "summary": outcome.headline,
        "recommendation": match outcome.verdict { "ready" => json!("proceed"), verdict @ ("split" | "options") => json!(verdict), _ => Value::Null },
        "missingAccess": missing.filter(|text| !text.is_empty()).map(|text| js::truncate(&text, DISCOVERY_ITEM_MAX)),
        "asked": [],
        "unrequestable": (outcome.verdict == "needs_human").then(|| js::truncate(&outcome.headline, DISCOVERY_ITEM_MAX)),
        "packages": outcome.children.iter().flatten().map(|child| {
            let mut package = json!({ "title": child.title, "risk": child.risk });
            if !child.repo_id.is_empty() { package["repoId"] = json!(child.repo_id); }
            if !child.repo_name.is_empty() { package["repoName"] = json!(child.repo_name); }
            package
        }).collect::<Vec<_>>(),
        "bug": bug,
        "reproduction": reproduction,
        "decision": null,
        // Approaches to choose among wait on the ticket for the user's choice.
        "options": outcome.options.clone().unwrap_or_default(),
        "constraints": constraints,
        "choice": null,
        "workstreamId": null,
        "updatedAt": updated_at,
        // Discovery could not judge at all: a failed turn, not a question for a person.
        "failed": outcome.reasons.iter().any(|item| item.code == TURN_FAILED),
    })
}

/// A repository the workspace could not be given is a blocked state that names it, never a format error.
pub fn repository_blocked(name: &str, reason: &str) -> DiscoveryOutcome {
    let unblock = format!("Make {name} readable to the worker ({reason}), then run discovery again.");
    let reason = finding("repo_unavailable", format!("{name} could not be checked out for discovery: {reason}"), "blocked", Some(unblock));
    DiscoveryOutcome {
        verdict: "blocked",
        headline: reason.summary.clone(),
        reasons: vec![reason.clone()],
        brief: None,
        children: None,
        blockers: vec![reason],
        questions: Vec::new(),
        withheld_split: None,
        options: None,
    }
}

/// After the worker had its chance to fix a malformed result, in words a person can act on.
fn unusable_result(error: &str) -> DiscoveryOutcome {
    needs_human(&format!(
        "Discovery wrote a result the platform could not use, even after being asked to correct it. The last problem was: {error} Run discovery again, or describe the work yourself."
    ))
}

pub fn needs_human(headline: &str) -> DiscoveryOutcome {
    let reason = finding(TURN_FAILED, headline, "needs_human", None);
    DiscoveryOutcome {
        verdict: "needs_human",
        headline: headline.to_string(),
        reasons: vec![reason],
        brief: None,
        children: None,
        blockers: Vec::new(),
        questions: vec![headline.to_string()],
        withheld_split: None,
        options: None,
    }
}

struct Run<'a> {
    project_id: &'a str,
    task_id: &'a str,
    payload: &'a Value,
    step: Option<&'a str>,
}

async fn emit(reach: &Reach<'_>, run: &Run<'_>, kind: &str, node_id: Option<String>, mut body: Value) -> Result<Delivered> {
    body["taskId"] = json!(run.task_id);
    body["fromDiscovery"] = json!(true);
    let event = WorkflowEvent { project_id: run.project_id.to_string(), kind: kind.to_string(), source_node_id: node_id, payload: body };
    deliver_workflow_event_on(reach, &event, run.step).await
}

fn judgement(verdict: &str, headline: &str, repo_id: Option<&str>, delivery: &Delivered) -> Value {
    json!({ "verdict": verdict, "headline": headline, "repoId": repo_id, "delivery": delivery.to_value() })
}

/// A ticket that discovery could not move forward is not in progress: nothing is working it.
async fn release_ticket(reach: &Reach<'_>, task_id: &str) -> Result<()> {
    let active: Vec<String> = ACTIVE_WORKSTREAM_STATUSES.iter().map(|status| status.to_string()).collect();
    let released = sqlx::query(
        "update project_tasks set status = 'planned', updated_at = now()
          where id = $1 and status = 'in_progress'
            and not exists (select 1 from workstreams w where w.project_task_id = $1 and w.archived = false and w.kind in ('work', 'investigation') and w.status = any($2))",
    )
    .bind(task_id)
    .bind(&active)
    .execute(reach.db)
    .await?;
    if released.rows_affected() > 0 {
        crate::domain::board_start::board_changed(reach).await?;
    }
    Ok(())
}

async fn emit_outcome(reach: &Reach<'_>, run: &Run<'_>, outcome: &DiscoveryOutcome, bug: bool, constraints: &[String]) -> Result<Value> {
    let (project_id, task_id, payload) = (run.project_id, run.task_id, run.payload);
    let node_id = project_node(reach.db, project_id, DISCOVERY_AGENT).await?.map(|node| node.id);
    let record = stored_record(outcome, bug, constraints, &js::now_iso());
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(task_id).bind(&record).execute(reach.db).await?;
    if matches!(outcome.verdict, "blocked" | "needs_human") {
        release_ticket(reach, task_id).await?;
    }
    if let (Some(brief), "ready") = (&outcome.brief, outcome.verdict) {
        let body = json!({
            "verdict": "ready",
            "repoId": brief.repo_id,
            "actorId": payload.get("actorId").cloned().unwrap_or(Value::Null),
            "trigger": payload.get("trigger").cloned().unwrap_or(Value::Null),
            "brief": brief,
        });
        let delivery = emit(reach, run, "ticket.ready", node_id, body).await?;
        return Ok(judgement(outcome.verdict, &outcome.headline, Some(&brief.repo_id), &delivery));
    }
    let mut body = json!({
        "verdict": outcome.verdict,
        "headline": outcome.headline,
        "reasons": outcome.reasons,
        "blockers": outcome.blockers,
        "questions": outcome.questions,
        "children": outcome.children,
        "withheldSplit": outcome.withheld_split,
    });
    if let Some(options) = &outcome.options {
        body["options"] = json!(options);
    }
    let delivery = emit(reach, run, "work.state_changed", node_id, body).await?;
    Ok(judgement(outcome.verdict, &outcome.headline, None, &delivery))
}

pub fn objective_for(task_id: &str, snapshot: &Value, payload: &Value) -> String {
    let repos = snapshot["repositories"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|repo| format!("- {} ({})", repo["name"].as_str().unwrap_or_default(), repo["id"].as_str().unwrap_or_default()))
        .collect::<Vec<_>>()
        .join("\n");
    [
        format!("Ticket: {task_id}"),
        format!("Actor: {}", payload.get("actorId").and_then(Value::as_str).unwrap_or("discovery")),
        format!("Trigger: {}", payload.get("trigger").and_then(Value::as_str).unwrap_or("workflow")),
        format!("Title: {}", snapshot["package"]["title"].as_str().unwrap_or_default()),
        String::new(),
        snapshot["package"]["objective"].as_str().unwrap_or_default().to_string(),
        String::new(),
        "Repositories in this project. Read every one, not only the one the ticket names:".to_string(),
        if repos.is_empty() { "(none)".to_string() } else { repos },
        String::new(),
        "Write discovery.json only. Include summary, inspected, couldNotInspect, risks, questions, touches, proposal or null, gaps, signals (ci, contracts, read per repository), reproduction or null, and options (two or more materially different approaches, or empty). Do not choose the verdict or the approach, and do not implement.".to_string(),
    ]
    .join("\n")
}

fn ticket_line(objective: &str, label: &str) -> Option<String> {
    let prefix = format!("{label}: ");
    objective
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .and_then(|rest| rest.split(char::is_whitespace).next())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// An event this container emitted itself is passed through; a harness that cannot run is reported as `needs_human`.
async fn handle_ticket_ready(reach: &Reach<'_>, project_id: &str, payload: &Value, delivered_to: Option<ProjectWorkflowNode>) -> Result<Value> {
    if payload.get("fromDiscovery") == Some(&Value::Bool(true)) {
        return Ok(json!({
            "verdict": "ready",
            "headline": "Discovery already judged this package.",
            "repoId": payload.get("repoId").filter(|id| id.is_string()),
            "passthrough": true,
            "delivery": { "deliveries": [], "results": [] },
        }));
    }
    let task_id = payload.get("taskId").and_then(Value::as_str).map(js::trim).unwrap_or_default().to_string();
    let target = match delivered_to {
        Some(node) => Some(node),
        None => project_node(reach.db, project_id, DISCOVERY_AGENT).await?,
    };
    let node_id = target.as_ref().map(|node| node.id.clone());
    let refuse = |headline: String| {
        let node_id = node_id.clone();
        let task_id = task_id.clone();
        async move {
            // Refused before a turn ran: no step workstream exists to record it on.
            let run = Run { project_id, task_id: &task_id, payload, step: None };
            let delivery = emit(reach, &run, "work.state_changed", node_id, json!({ "verdict": "needs_human", "headline": headline })).await?;
            Ok::<Value, anyhow::Error>(judgement("needs_human", &headline, None, &delivery))
        }
    };
    if task_id.is_empty() {
        return refuse("ticket.ready did not name a package.".into()).await;
    }
    let harness = match crate::domain::task_worker::node_turn_harness(reach.db, project_id, target.as_ref(), "Discovery").await? {
        Ok(harness) => harness,
        Err(error) => return refuse(error).await,
    };
    let snapshot = match observe_package(reach.db, project_id, &task_id, &observe_input(payload)).await? {
        Ok(snapshot) => snapshot,
        Err(error) => return refuse(error).await,
    };
    let title = js::truncate(&format!("Discovery: {}", snapshot["package"]["title"].as_str().unwrap_or_default()), 200);
    let turn = json!({
        "agent": DISCOVERY_AGENT,
        "projectId": project_id,
        "projectTaskId": task_id,
        "title": title,
        "objective": objective_for(&task_id, &snapshot, payload),
        "instructions": [DISCOVERY_INSTRUCTIONS],
    });
    crate::domain::node_turns::enqueue_on_harness(reach.db, turn, harness).await.map_err(anyhow::Error::msg)?;
    Ok(json!({ "pending": true, "headline": PENDING }))
}

/// The turn's own objective plus what was wrong with the last result, so the worker fixes exactly that.
fn correction_objective(objective: &str, attempt: u32, error: &str, previous: &Value) -> String {
    let shown = js::truncate(&serde_json::to_string_pretty(previous).unwrap_or_default(), 6000);
    let base = objective.lines().filter(|line| !line.starts_with("Attempt: ")).collect::<Vec<_>>().join("\n");
    format!(
        "{base}\nAttempt: {attempt}\n\nYour previous discovery.json was rejected. The exact problem: {error}\nFix that, keep what was right, and write discovery.json again in the allowed format. If you could not read something, record that as unreadable instead of guessing.\n\nPrevious discovery.json:\n{shown}"
    )
}

/// Sends a malformed result back once with its exact error; only a second failure reaches a person.
async fn reject_result(reach: &Reach<'_>, run: &Run<'_>, objective: &str, attempt: u32, error: String, previous: &Value, bug: bool) -> Result<Value> {
    if attempt < ATTEMPTS_MAX {
        let target = project_node(reach.db, run.project_id, DISCOVERY_AGENT).await?;
        if let Ok(harness) = crate::domain::task_worker::node_turn_harness(reach.db, run.project_id, target.as_ref(), "Discovery").await? {
            let title = sqlx::query_scalar::<_, String>("select title from project_tasks where id = $1").bind(run.task_id).fetch_optional(reach.db).await?.unwrap_or_default();
            let turn = json!({
                "agent": DISCOVERY_AGENT,
                "projectId": run.project_id,
                "projectTaskId": run.task_id,
                "title": js::truncate(&format!("Discovery (correction): {title}"), 200),
                "objective": correction_objective(objective, attempt + 1, &error, previous),
                "instructions": [DISCOVERY_INSTRUCTIONS],
            });
            if crate::domain::node_turns::enqueue_on_harness(reach.db, turn, harness).await.is_ok() {
                return Ok(json!({ "pending": true, "headline": PENDING }));
            }
        }
    }
    emit_outcome(reach, run, &unusable_result(&error), bug, &[]).await
}

async fn on_discovery_result(reach: &Reach<'_>, result: &Value) -> Result<Value> {
    let turn_id = result.get("turnId").and_then(Value::as_str).unwrap_or_default();
    let Some(turn) = sqlx::query("select project_id, objective, step_workstream_id from node_turns where id = $1").bind(turn_id).fetch_optional(reach.db).await? else { return Ok(Value::Null) };
    let project_id: String = turn.try_get("project_id")?;
    let objective: String = turn.try_get::<Option<String>, _>("objective")?.unwrap_or_default();
    let payload = json!({ "actorId": ticket_line(&objective, "Actor"), "trigger": ticket_line(&objective, "Trigger") });
    let Some(task_id) = ticket_line(&objective, "Ticket") else { return Ok(Value::Null) };
    let attempt = ticket_line(&objective, "Attempt").and_then(|attempt| attempt.parse::<u32>().ok()).unwrap_or(1);
    let step: Option<String> = turn.try_get("step_workstream_id")?;
    let run = Run { project_id: &project_id, task_id: &task_id, payload: &payload, step: step.as_deref() };
    if result.get("status").and_then(Value::as_str) != Some("completed") {
        let error = result.get("error").and_then(Value::as_str).map(js::trim).filter(|error| !error.is_empty());
        let outcome = match error.and_then(repository_unavailable_in) {
            Some((name, reason)) => repository_blocked(name, reason),
            None => needs_human(error.unwrap_or("Discovery did not finish inspecting this package.")),
        };
        return emit_outcome(reach, &run, &outcome, false, &[]).await;
    }
    let Some(output) = object(result.get("output")) else {
        let error = "discovery.json was missing or was not one JSON object.".to_string();
        return reject_result(reach, &run, &objective, attempt, error, &Value::Null, false).await;
    };
    let found = output.as_object().cloned().unwrap_or_default();
    let mut snapshot = match observe_package(reach.db, &project_id, &task_id, &found_input(&found)).await? {
        Ok(snapshot) => snapshot,
        Err(error) => return emit_outcome(reach, &run, &needs_human(&error), false, &[]).await,
    };
    if let Some(summary) = found.get("summary").filter(|summary| summary.is_string()) {
        snapshot["summary"] = summary.clone();
    }
    for key in ["inspected", "couldNotInspect", "risks"] {
        if let Some(list) = found.get(key).filter(|list| list.is_array()) {
            snapshot[key] = json!(strings(list));
        }
    }
    let bug = snapshot["package"]["bug"] == json!(true);
    match assess_discovery(&snapshot) {
        Err(error) => reject_result(reach, &run, &objective, attempt, error, &output, bug).await,
        Ok(outcome) => {
            // The constraints the ticket states, which an option that breaks one quotes.
            let constraints = user_constraints(snapshot["package"]["objective"].as_str().unwrap_or_default());
            emit_outcome(reach, &run, &outcome, bug, &constraints).await
        }
    }
}

pub struct DiscoveryPlugin;

impl NativePlugin for DiscoveryPlugin {
    fn id(&self) -> &'static str {
        DISCOVERY_PLUGIN_ID
    }

    fn workflow(&self) -> Vec<NativeBinding> {
        // An approved design's implementation ticket is judged like any other package.
        vec![NativeBinding { agent: DISCOVERY_AGENT.to_string(), event: "ticket.ready" }, NativeBinding { agent: DISCOVERY_AGENT.to_string(), event: "design.approved" }]
    }

    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        async move {
            let delivered_to = call.delivery.get("to").and_then(|node| serde_json::from_value::<ProjectWorkflowNode>(node.clone()).ok());
            handle_ticket_ready(reach, call.project_id, call.payload, delivered_to).await
        }
        .boxed()
    }

    fn turns(&self) -> Vec<String> {
        vec![DISCOVERY_AGENT.to_string()]
    }

    fn turn_result<'a>(&'a self, reach: &'a Reach<'a>, result: &'a Value) -> BoxFuture<'a, Result<Value>> {
        on_discovery_result(reach, result).boxed()
    }
}
