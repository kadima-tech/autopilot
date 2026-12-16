//! The discovery plugin (`autopilot.discovery`): queues a discovery turn on `ticket.ready` and emits the computed verdict; it never starts a worker or creates child tickets.

use anyhow::Result;
use autopilot_contracts::discovery::{ticket_is_bug, user_constraints, DISCOVERY_ITEM_MAX};
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use autopilot_contracts::worker_protocol::output_unusable_in;
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use super::discovery_assess::{assess_discovery, finding, DiscoveryOutcome, DISCOVERY_AGENT, DISCOVERY_INSTRUCTIONS};
use super::discovery_context::{project_state, PROJECT_STATE_HEADING};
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
const INVESTIGATING: &str = "Discovery asked a read-only investigation for what it could not read itself. It runs again with the findings.";
/// Rounds of investigation one discovery may ask for before what is still unsettled blocks it.
const INVESTIGATION_ROUNDS: u32 = 2;
const INVESTIGATION_QUESTIONS_MAX: usize = 5;
/// Characters of one investigation's report carried into the next discovery turn.
const REPORT_MAX: usize = 3000;
/// A node turn's objective holds at most this many characters.
const OBJECTIVE_MAX: usize = 16_000;
const FINDINGS_HEADING: &str = "## Investigation findings";
const INVESTIGATION_ACTOR: &str = "system:discovery";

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
    // An unreadable item with no unblock of its own is covered by the gap that asks for its access.
    let asked = |item: &&super::discovery_assess::DiscoveryFinding| item.unblock.is_some() || item.code != "could_not_inspect";
    let missing = blocked.then(|| outcome.blockers.iter().filter(asked).map(|item| item.unblock.clone().unwrap_or_else(|| item.summary.clone())).collect::<Vec<_>>().join(" "));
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
async fn release_ticket(db: &PgPool, task_id: &str) -> Result<()> {
    let active: Vec<String> = ACTIVE_WORKSTREAM_STATUSES.iter().map(|status| status.to_string()).collect();
    let released = sqlx::query(
        "update project_tasks set status = 'planned', updated_at = now()
          where id = $1 and status = 'in_progress'
            and not exists (select 1 from workstreams w where w.project_task_id = $1 and w.archived = false and w.kind in ('work', 'investigation') and w.status = any($2))",
    )
    .bind(task_id)
    .bind(&active)
    .execute(db)
    .await?;
    if released.rows_affected() > 0 {
        board_changed(db).await?;
    }
    Ok(())
}

async fn emit_outcome(reach: &Reach<'_>, run: &Run<'_>, outcome: &DiscoveryOutcome, bug: bool, constraints: &[String]) -> Result<Value> {
    let (project_id, task_id, payload) = (run.project_id, run.task_id, run.payload);
    let node_id = project_node(reach.db, project_id, DISCOVERY_AGENT).await?.map(|node| node.id);
    let record = stored_record(outcome, bug, constraints, &js::now_iso());
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(task_id).bind(&record).execute(reach.db).await?;
    if outcome.verdict != "ready" {
        release_ticket(reach.db, task_id).await?;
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

/// Records `outcome` in place of the ticket's discovery, keeping what the ticket said about itself, and frees the ticket.
async fn replace_discovery(db: &PgPool, task_id: &str, outcome: &DiscoveryOutcome) -> Result<()> {
    let stored: Option<Value> = sqlx::query_scalar("select discovery from project_tasks where id = $1").bind(task_id).fetch_optional(db).await?.flatten();
    let stored = object(stored.as_ref());
    let bug = stored.as_ref().and_then(|stored| stored.get("bug")).and_then(Value::as_bool).unwrap_or(false);
    let constraints = stored.as_ref().map(|stored| strings(&stored["constraints"])).unwrap_or_default();
    let record = stored_record(outcome, bug, &constraints, &js::now_iso());
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(task_id).bind(&record).execute(db).await?;
    release_ticket(db, task_id).await?;
    board_changed(db).await
}

async fn board_changed(db: &PgPool) -> Result<()> {
    let mut conn = db.acquire().await?;
    crate::stream::publish_hint(&mut conn, autopilot_contracts::stream::StreamHintKind::Board).await?;
    Ok(())
}

/// Discovery found the ticket ready and engineering was refused: the ticket says why and offers to run again. A ticket with work under way keeps its record.
pub async fn engineering_not_started(reach: &Reach<'_>, task_id: &str, error: &str) -> Result<()> {
    if crate::domain::project_task_start::active_project_task_work(reach.db, task_id).await?.is_some() {
        return Ok(());
    }
    let headline = format!("Discovery found this ticket ready, but engineering could not start: {} Start the ticket again when that is resolved.", js::trim(error));
    replace_discovery(reach.db, task_id, &needs_human(&headline)).await
}

/// A discovery left this long with nothing working on it is settled by the sweep; a run or turn ending settles it at once.
pub const STOPPED_GRACE_SECONDS: f64 = 120.0;
const WAITING_RUN_STATUSES: &[&str] = &["pending_approval", "queued", "leased", "running", "recovering", "paused", "stalled"];
const ACTIVE_TURN_STATUSES: &[&str] = &["queued", "leased", "running"];
/// Characters of a run's error the ticket repeats.
const STOPPED_ERROR_MAX: usize = 400;

/// Why a run or turn that ended left no result, in words for the ticket.
pub fn stopped_reason(what: &str, status: Option<&str>, error: Option<&str>) -> String {
    let error = error.map(js::trim).filter(|error| !error.is_empty()).map(|error| format!(": {}", js::truncate(error, STOPPED_ERROR_MAX))).unwrap_or_default();
    match status {
        Some("failed") => format!("The {what} failed before discovery recorded a result{error}"),
        Some("cancelled") => format!("The {what} was stopped before discovery recorded a result{error}"),
        Some(_) => format!("The {what} ended without recording a discovery result{error}"),
        None => format!("Discovery started, but no {what} was ever queued for it"),
    }
}

async fn discovery_turn_active(db: &PgPool, task_id: &str) -> Result<bool> {
    let turns: Vec<String> = ACTIVE_TURN_STATUSES.iter().map(|status| status.to_string()).collect();
    let turn: Option<i32> = sqlx::query_scalar("select 1 from node_turns where project_task_id = $1 and agent = $2 and status = any($3) limit 1")
        .bind(task_id)
        .bind(DISCOVERY_AGENT)
        .bind(&turns)
        .fetch_optional(db)
        .await?;
    Ok(turn.is_some())
}

/// Why the discovery recorded on `task_id` has stopped, or none while a run, turn or investigation still works it.
async fn discovery_stopped(db: &PgPool, task_id: &str, workstream_id: Option<&str>) -> Result<Option<String>> {
    if discovery_turn_active(db, task_id).await? {
        return Ok(None);
    }
    let Some(workstream_id) = workstream_id.filter(|id| !id.is_empty()) else {
        let last: Option<(String, Option<String>)> = sqlx::query_as("select status, error from node_turns where project_task_id = $1 and agent = $2 order by created_at desc limit 1")
            .bind(task_id)
            .bind(DISCOVERY_AGENT)
            .fetch_optional(db)
            .await?;
        return Ok(Some(match last {
            Some((status, error)) => stopped_reason("discovery run", Some(&status), error.as_deref()),
            None => stopped_reason("discovery run", None, None),
        }));
    };
    let Some((archived, kind)) = sqlx::query_as::<_, (bool, Option<String>)>("select archived, kind from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await? else {
        return Ok(Some(format!("The workstream discovery ran in ({workstream_id}) no longer exists")));
    };
    let what = if kind.as_deref() == Some("investigation") { "investigation discovery waited on" } else { "discovery run" };
    if archived {
        return Ok(Some(format!("The {what} ({workstream_id}) was closed before discovery recorded a result")));
    }
    let waiting: Vec<String> = WAITING_RUN_STATUSES.iter().map(|status| status.to_string()).collect();
    let live: Option<i32> = sqlx::query_scalar("select 1 from runs where workstream_id = $1 and status = any($2) limit 1").bind(workstream_id).bind(&waiting).fetch_optional(db).await?;
    if live.is_some() {
        return Ok(None);
    }
    let last: Option<(String, Option<String>)> =
        sqlx::query_as("select status, error from runs where workstream_id = $1 order by created_at desc limit 1").bind(workstream_id).fetch_optional(db).await?;
    Ok(Some(stopped_reason(&format!("{what} ({workstream_id})"), last.as_ref().map(|(status, _)| status.as_str()), last.as_ref().and_then(|(_, error)| error.as_deref()))))
}

/// A ticket reads as in discovery only while discovery is working: one whose run, turn or investigation ended without a result needs a person, with the reason. `task_id` none sweeps every ticket.
pub async fn settle_stopped(db: &PgPool, task_id: Option<&str>, grace_seconds: f64) -> Result<Vec<String>> {
    let open: Vec<(String, Option<String>)> = sqlx::query_as(
        "select id, discovery->>'workstreamId' from project_tasks
          where discovery->>'status' = 'discovering' and ($1::text is null or id = $1)
            and coalesce(nullif(discovery->>'updatedAt', '')::timestamptz, updated_at) < now() - make_interval(secs => $2)",
    )
    .bind(task_id)
    .bind(grace_seconds)
    .fetch_all(db)
    .await?;
    let mut settled = Vec::new();
    for (task_id, workstream_id) in open {
        let Some(reason) = discovery_stopped(db, &task_id, workstream_id.as_deref()).await? else { continue };
        let headline = format!("{reason}. Start the ticket again to re-run discovery, or proceed without it.");
        replace_discovery(db, &task_id, &needs_human(&headline)).await?;
        settled.push(task_id);
    }
    Ok(settled)
}

/// How often tickets left in discovery with nothing working on them are settled.
const SETTLE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

pub fn start_settling(db: PgPool) {
    crate::profile_scope::spawn(async move {
        loop {
            match settle_stopped(&db, None, STOPPED_GRACE_SECONDS).await {
                Ok(settled) if settled.is_empty() => {}
                Ok(settled) => println!("[server] {} ticket(s) were left in discovery with nothing running; each now says why", settled.len()),
                Err(err) => eprintln!("[server] could not settle stopped discoveries: {err:#}"),
            }
            tokio::time::sleep(SETTLE_EVERY).await;
        }
    });
}

async fn ticket_is_bug_of(db: &PgPool, task_id: &str) -> Result<bool> {
    let row: Option<(Option<Value>, Option<String>)> = sqlx::query_as("select external_metadata, objective from project_tasks where id = $1").bind(task_id).fetch_optional(db).await?;
    let Some((metadata, objective)) = row else { return Ok(false) };
    let metadata = object(metadata.as_ref());
    let objective = objective.map(Value::String);
    Ok(ticket_is_bug(metadata.as_ref().and_then(|metadata| metadata.get("labels")), objective.as_ref()))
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
        "Write discovery.json only. Include summary, inspected, couldNotInspect, risks, questions, touches, proposal or null, gaps, signals (ci, contracts, read per repository), reproduction or null, options (two or more materially different approaches, or empty), and investigations (facts only a running computer or system shows, or empty). Do not choose the verdict or the approach, and do not implement.".to_string(),
    ]
    .join("\n")
}

/// The objective a discovery turn starts from: the ticket, the findings of investigations it asked for, then the project's state from the control plane, cut at the end when too long.
async fn turn_objective(db: &PgPool, project_id: &str, task_id: &str, snapshot: &Value, payload: &Value, findings: Option<(u32, &str)>) -> Result<String> {
    let mut parts = vec![objective_for(task_id, snapshot, payload)];
    if let Some((rounds, findings)) = findings {
        parts.push(format!(
            "Investigated: {rounds}\n\n{FINDINGS_HEADING}\nRead-only investigations answered what you listed under `investigations`. Use what they found; list a fact again only if they could not settle it.\n{}",
            findings.trim()
        ));
    }
    parts.push(project_state(db, project_id, task_id).await?);
    Ok(js::truncate(&parts.join("\n\n"), OBJECTIVE_MAX))
}

/// The part of an objective before the project state, and the project state.
fn split_state(objective: &str) -> (&str, &str) {
    match objective.find(PROJECT_STATE_HEADING) {
        Some(at) => (objective[..at].trim_end(), &objective[at..]),
        None => (objective.trim_end(), ""),
    }
}

/// The findings an earlier round carried, without their heading.
fn earlier_findings(objective: &str) -> String {
    let (before, _) = split_state(objective);
    let Some(at) = before.find(FINDINGS_HEADING) else { return String::new() };
    before[at + FINDINGS_HEADING.len()..].lines().skip_while(|line| !line.starts_with("### ")).collect::<Vec<_>>().join("\n")
}

/// Each `{"question","scope"?}` (or plain text) discovery listed under `investigations`.
pub fn investigation_questions(found: &Map<String, Value>) -> Vec<(String, Option<String>)> {
    found
        .get("investigations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| match item {
            Value::String(question) => Some((question.clone(), None)),
            Value::Object(item) => item.get("question").and_then(Value::as_str).map(|question| {
                (question.to_string(), item.get("scope").and_then(Value::as_str).map(js::trim).filter(|scope| !scope.is_empty()).map(str::to_string))
            }),
            _ => None,
        })
        .map(|(question, scope)| (js::trim(&question).to_string(), scope))
        .filter(|(question, _)| !question.is_empty())
        .take(INVESTIGATION_QUESTIONS_MAX)
        .collect()
}

fn investigation_question(questions: &[(String, Option<String>)]) -> String {
    questions
        .iter()
        .enumerate()
        .map(|(index, (question, scope))| format!("{}. {question}{}", index + 1, scope.as_ref().map(|scope| format!("\n   Where to look: {scope}")).unwrap_or_default()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Starts one read-only investigation for every question and keeps the ticket in discovery, linked to it; Err is why none could start.
async fn start_investigation(reach: &Reach<'_>, run: &Run<'_>, questions: &[(String, Option<String>)], bug: bool) -> Result<Result<(), String>> {
    use autopilot_contracts::commands::{parse_command, CommandInput};
    let db = reach.db;
    let title: String = sqlx::query_scalar("select title from project_tasks where id = $1").bind(run.task_id).fetch_optional(db).await?.unwrap_or_default();
    let asker = format!("discovery for the ticket \"{}\"", js::truncate(&title, 120));
    let question = format!("Discovery needs these facts to judge the ticket and cannot read them itself. Establish each one, read-only:\n{}", investigation_question(questions));
    let mut payload = crate::domain::agent_threads::investigation_task(db, run.project_id, &asker, &js::truncate(&format!("Discovery: {title}"), 200), &question, None).await?;
    let target = project_node(db, run.project_id, DISCOVERY_AGENT).await?;
    if let Ok(harness) = crate::domain::task_worker::node_turn_harness(db, run.project_id, target.as_ref(), "Discovery").await? {
        payload.insert("adapter".into(), json!(harness.adapter));
        payload.extend(harness.model.map(|model| ("model".to_string(), json!(model))));
        payload.extend(harness.profile_id.map(|profile| ("profileId".to_string(), json!(profile))));
    }
    let input = match parse_command("task.create", Some(&Value::Object(payload))) {
        Ok(CommandInput::TaskCreate(input)) => input,
        Ok(_) => return Ok(Err("the investigation could not be described".into())),
        Err(error) => return Ok(Err(error.message().to_string())),
    };
    let created = match crate::domain::tasks::create_task(reach, &input, INVESTIGATION_ACTOR).await? {
        Ok(created) => created,
        Err(error) => return Ok(Err(error)),
    };
    let Some(workstream_id) = created.get("workstreamId").and_then(Value::as_str) else { return Ok(Err("no investigation workstream was created".into())) };
    let mut record = autopilot_contracts::discovery::fresh_discovery("discovering", Some(workstream_id), bug, &js::now_iso());
    record.summary = INVESTIGATING.to_string();
    record.asked = questions.iter().map(|(question, _)| js::truncate(question, 400)).collect();
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(run.task_id).bind(record.stored()).execute(db).await?;
    Ok(Ok(()))
}

/// When the investigation a discovery is waiting on ends, discovery runs again with its report; false when no discovery waits on it.
pub async fn investigation_ended(reach: &Reach<'_>, workstream_id: &str, run_id: &str, error: Option<&str>) -> Result<bool> {
    let db = reach.db;
    let waiting: Option<(String, String)> = sqlx::query_as(
        "select id, project_id from project_tasks where discovery->>'status' = 'discovering' and discovery->>'workstreamId' = $1 limit 1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some((task_id, project_id)) = waiting else { return Ok(false) };
    let previous: Option<String> =
        sqlx::query_scalar("select objective from node_turns where project_task_id = $1 and agent = $2 order by created_at desc limit 1").bind(&task_id).bind(DISCOVERY_AGENT).fetch_optional(db).await?;
    let previous = previous.unwrap_or_default();
    let reply: Option<Option<String>> = sqlx::query_scalar(
        "select payload->>'text' from events where chat_surface = 'workstream' and chat_id = $1 and turn_id = $2 and type = 'agent.message' order by seq desc limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    let report = reply.flatten().map(|text| js::trim(&text).to_string()).filter(|text| !text.is_empty());
    let report = report.unwrap_or_else(|| format!("The investigation ended without a report{}.", error.map(|error| format!(": {error}")).unwrap_or_default()));
    let rounds = ticket_line(&previous, "Investigated").and_then(|rounds| rounds.parse::<u32>().ok()).unwrap_or(0) + 1;
    let findings = format!("{}\n\n### Round {rounds} (investigation {workstream_id})\n{}", earlier_findings(&previous), js::truncate(&report, REPORT_MAX));
    let payload = json!({ "actorId": ticket_line(&previous, "Actor"), "trigger": ticket_line(&previous, "Trigger") });
    let target = project_node(db, &project_id, DISCOVERY_AGENT).await?;
    let harness = crate::domain::task_worker::node_turn_harness(db, &project_id, target.as_ref(), "Discovery").await?;
    let snapshot = observe_package(db, &project_id, &task_id, &ObserveInput::default()).await?;
    let (Ok(harness), Ok(snapshot)) = (harness, snapshot) else {
        let run = Run { project_id: &project_id, task_id: &task_id, payload: &payload, step: None };
        let outcome = needs_human("Discovery could not run again with the investigation's findings: no harness can run it in this project.");
        emit_outcome(reach, &run, &outcome, false, &[]).await?;
        return Ok(true);
    };
    let turn = json!({
        "agent": DISCOVERY_AGENT,
        "projectId": project_id,
        "projectTaskId": task_id,
        "title": js::truncate(&format!("Discovery: {}", snapshot["package"]["title"].as_str().unwrap_or_default()), 200),
        "objective": turn_objective(db, &project_id, &task_id, &snapshot, &payload, Some((rounds, &findings))).await?,
        "instructions": [DISCOVERY_INSTRUCTIONS],
    });
    crate::domain::node_turns::enqueue_on_harness(db, turn, harness).await.map_err(anyhow::Error::msg)?;
    Ok(true)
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
    if discovery_turn_active(reach.db, &task_id).await? {
        return Ok(json!({ "pending": true, "headline": PENDING }));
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
        "objective": turn_objective(reach.db, project_id, &task_id, &snapshot, payload, None).await?,
        "instructions": [DISCOVERY_INSTRUCTIONS],
    });
    crate::domain::node_turns::enqueue_on_harness(reach.db, turn, harness).await.map_err(anyhow::Error::msg)?;
    Ok(json!({ "pending": true, "headline": PENDING }))
}

/// The turn's own objective plus what was wrong with the last result, so the worker fixes exactly that.
fn correction_objective(objective: &str, attempt: u32, error: &str, previous: &Value) -> String {
    let shown = js::truncate(&serde_json::to_string_pretty(previous).unwrap_or_default(), 6000);
    let (base, state) = split_state(objective);
    let base = base.lines().filter(|line| !line.starts_with("Attempt: ")).collect::<Vec<_>>().join("\n");
    let corrected = format!(
        "{base}\nAttempt: {attempt}\n\nYour previous discovery.json was rejected. The exact problem: {error}\nFix that, keep what was right, and write discovery.json again in the allowed format. If you could not read something, record that as unreadable instead of guessing.\n\nPrevious discovery.json:\n{shown}\n\n{state}"
    );
    js::truncate(corrected.trim_end(), OBJECTIVE_MAX)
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
        if let Some(problem) = error.and_then(output_unusable_in) {
            let bug = ticket_is_bug_of(reach.db, &task_id).await?;
            return reject_result(reach, &run, &objective, attempt, problem.to_string(), &Value::Null, bug).await;
        }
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
    let asked = investigation_questions(&found);
    let rounds = ticket_line(&objective, "Investigated").and_then(|rounds| rounds.parse::<u32>().ok()).unwrap_or(0);
    let mut unsettled: Vec<String> = Vec::new();
    if !asked.is_empty() {
        let bug = ticket_is_bug_of(reach.db, &task_id).await?;
        let why = if rounds >= INVESTIGATION_ROUNDS {
            format!("{rounds} investigations did not settle it")
        } else {
            match start_investigation(reach, &run, &asked, bug).await? {
                Ok(()) => return Ok(json!({ "pending": true, "headline": INVESTIGATING })),
                Err(reason) => format!("no investigation could start: {reason}"),
            }
        };
        unsettled = asked.iter().map(|(question, _)| format!("{question} ({why})")).collect();
    }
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
    if !unsettled.is_empty() {
        let mut unread = strings(&snapshot["couldNotInspect"]);
        unread.extend(unsettled);
        snapshot["couldNotInspect"] = json!(unread);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_discovery_says_what_ended_and_how() {
        assert_eq!(stopped_reason("discovery run", Some("failed"), Some(" lease expired ")), "The discovery run failed before discovery recorded a result: lease expired");
        assert_eq!(stopped_reason("discovery run (ws_1)", Some("completed"), None), "The discovery run (ws_1) ended without recording a discovery result");
        assert_eq!(stopped_reason("investigation discovery waited on (ws_2)", Some("cancelled"), Some("")), "The investigation discovery waited on (ws_2) was stopped before discovery recorded a result");
        assert_eq!(stopped_reason("discovery run", None, None), "Discovery started, but no discovery run was ever queued for it");
        assert!(stopped_reason("discovery run", Some("failed"), Some(&"x".repeat(2000))).encode_utf16().count() < 500);
    }

    #[test]
    fn a_refused_engineering_start_needs_a_person_and_keeps_what_the_ticket_said() {
        let record = stored_record(&needs_human("Discovery found this ticket ready, but engineering could not start: busy."), true, &["no downtime".into()], "2026-12-14T00:00:00.000Z");
        assert_eq!((record["status"].as_str(), record["failed"].as_bool(), record["bug"].as_bool()), (Some("needs_human"), Some(true), Some(true)));
        assert_eq!(record["constraints"], json!(["no downtime"]));
        assert!(record["summary"].as_str().unwrap().contains("engineering could not start: busy."));
    }

    #[test]
    fn investigations_are_questions_with_where_to_look() {
        let found = json!({ "investigations": [{ "question": " Is Docker installed? ", "scope": "the Mac Studio" }, "Does loopback TCP connect?", { "scope": "no question" }, 3] });
        let asked = investigation_questions(found.as_object().unwrap());
        assert_eq!(asked, vec![("Is Docker installed?".to_string(), Some("the Mac Studio".to_string())), ("Does loopback TCP connect?".to_string(), None)]);
        assert_eq!(investigation_question(&asked), "1. Is Docker installed?\n   Where to look: the Mac Studio\n2. Does loopback TCP connect?");
        assert!(investigation_questions(&Map::new()).is_empty());
    }

    #[test]
    fn findings_carry_into_the_next_round_and_the_state_stays_last() {
        let objective = format!("Ticket: t\n\nInvestigated: 1\n\n{FINDINGS_HEADING}\nUse them.\n### Round 1 (investigation ws_1)\nDocker 27.\n\n{PROJECT_STATE_HEADING}\nplaybook");
        assert_eq!(earlier_findings(&objective), "### Round 1 (investigation ws_1)\nDocker 27.");
        assert_eq!(earlier_findings("Ticket: t"), "");
        let corrected = correction_objective(&objective, 2, "bad shape", &json!({}));
        assert!(corrected.ends_with("playbook") && corrected.contains("Attempt: 2") && corrected.contains("Docker 27."), "{corrected}");
        let long = format!("Ticket: t\n\n{PROJECT_STATE_HEADING}\n{}", "x".repeat(OBJECTIVE_MAX));
        let cut = correction_objective(&long, 2, "bad shape", &json!({}));
        assert!(cut.encode_utf16().count() <= OBJECTIVE_MAX && cut.contains("The exact problem: bad shape"), "the project state is cut, not the correction");
    }
}
