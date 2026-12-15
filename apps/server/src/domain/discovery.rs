use anyhow::Result;
use autopilot_contracts::discovery::{
    check_discovery_record, discovery_attention, discovery_choice_brief, discovery_choice_line, discovery_message, discovery_option_card,
    discovery_option_text, discovery_record_block, discovery_record_next, discovery_request, discovery_state_label, discovery_waiting,
    fresh_discovery, recorded_discovery, ticket_is_bug, user_constraints, DiscoveryOption, DiscoveryOptionSize, DiscoveryRecordContext,
    ProjectTaskDiscovery, ProjectTaskDiscoveryChoice, ReproductionHow, DISCOVERY_OPEN_STATUSES, DISCOVERY_WAITING_LABEL, DISCOVERY_RECORD_COMMAND, DISCOVERY_WAIT_COMMAND,
};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use sqlx::PgPool;
use std::collections::HashMap;

use crate::db::node_row;
use crate::domain::agent_tools::{AgentRun, Refusal, ToolAnswer};
use crate::domain::ids::new_id;
use crate::domain::store::append_workstream;
use crate::stream;
use serde_json::{json, Map, Value};

pub fn js_text(value: Option<&Value>) -> String {
    js::to_string(value).unwrap_or_default()
}

pub fn truthy_text(value: Option<&Value>) -> Option<String> {
    js::truthy(value).then(|| js_text(value))
}

pub fn as_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().map(|item| js::to_string(Some(item)).unwrap_or_else(|| "null".to_string())).collect(),
        _ => Vec::new(),
    }
}

/// JSON text is parsed; `null` when it is not JSON.
fn as_json(value: Option<&Value>) -> Value {
    value.map_or(Value::Null, crate::db::stored_json)
}

fn object(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| value.is_object() || value.is_array())
}

fn as_reproduction(value: Option<&Value>) -> Value {
    let Some(raw) = object(value) else { return Value::Null };
    let Some(how) = raw.get("how").and_then(Value::as_str).filter(|how| ReproductionHow::from_wire(how).is_some()) else { return Value::Null };
    json!({
        "how": how,
        "target": truthy_text(raw.get("target")),
        "command": js_text(raw.get("command")),
        "before": js_text(raw.get("before")),
        "after": js::to_string(raw.get("after")),
        "provedAt": truthy_text(raw.get("provedAt")),
    })
}

fn as_packages(value: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .map(|item| {
            let mut package = Map::new();
            package.insert("title".into(), json!(js_text(item.get("title"))));
            package.insert("risk".into(), json!(js_text(item.get("risk"))));
            for key in ["repoId", "repoName"] {
                if let Some(text) = truthy_text(item.get(key)) {
                    package.insert(key.into(), json!(text));
                }
            }
            Value::Object(package)
        })
        .collect()
}

fn as_options(value: Option<&Value>) -> Vec<DiscoveryOption> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .map(|item| DiscoveryOption {
            title: js_text(item.get("title")),
            changes: js_text(item.get("changes")),
            manual_steps: as_list(item.get("manualSteps")),
            repositories: as_list(item.get("repositories")),
            size: item.get("size").and_then(Value::as_str).filter(|size| DiscoveryOptionSize::from_wire(size).is_some()).unwrap_or("medium").to_string(),
            risk: js_text(item.get("risk")),
            violates: as_list(item.get("violates")),
        })
        .collect()
}

fn as_decision(value: Option<&Value>) -> Value {
    let Some(raw) = object(value) else { return Value::Null };
    json!({
        "kind": if raw.get("kind").and_then(Value::as_str) == Some("split") { "split" } else { "accept_risk" },
        "decidedBy": js_text(raw.get("decidedBy")),
        "decidedAt": js_text(raw.get("decidedAt")),
        "accepted": as_list(raw.get("accepted")),
        "packages": as_packages(raw.get("packages")),
        "createdTaskIds": as_list(raw.get("createdTaskIds")),
    })
}

/// Null when the ticket has none or is a design ticket.
pub fn discovery_view_from_row(row: &Map<String, Value>) -> Value {
    if js_text(row.get("kind")).as_str() == "design" {
        return Value::Null;
    }
    let raw = as_json(row.get("discovery"));
    let Some(raw) = raw.as_object() else { return Value::Null };
    let Some((status, label)) = raw.get("status").and_then(Value::as_str).and_then(|status| Some((status, discovery_state_label(status)?))) else {
        return Value::Null;
    };
    let options = as_options(raw.get("options"));
    let choice = object(raw.get("choice")).map(|choice| {
        let option = choice.get("option").and_then(Value::as_f64);
        (option, js_text(choice.get("title")), js_text(choice.get("text")), js_text(choice.get("decidedBy")), js_text(choice.get("decidedAt")))
    });
    let recommendation = raw.get("recommendation").and_then(Value::as_str).filter(|value| ["proceed", "split", "options"].contains(value));
    json!({
        "status": status,
        "inspected": as_list(raw.get("inspected")),
        "couldNotInspect": as_list(raw.get("couldNotInspect")),
        "risks": as_list(raw.get("risks")),
        "summary": js_text(raw.get("summary")),
        "recommendation": recommendation,
        "missingAccess": truthy_text(raw.get("missingAccess")),
        "asked": as_list(raw.get("asked")),
        "unrequestable": truthy_text(raw.get("unrequestable")),
        "packages": as_packages(raw.get("packages")),
        "bug": raw.get("bug") == Some(&Value::Bool(true)),
        "reproduction": as_reproduction(raw.get("reproduction")),
        "decision": as_decision(raw.get("decision")),
        "options": options,
        "constraints": as_list(raw.get("constraints")),
        "choice": choice.as_ref().map(|(option, title, text, by, at)| json!({
            "option": option.map(js::number_value),
            "title": title,
            "text": text,
            "decidedBy": by,
            "decidedAt": at,
        })),
        "workstreamId": truthy_text(raw.get("workstreamId")),
        "updatedAt": js_text(raw.get("updatedAt")),
        "failed": raw.get("failed") == Some(&Value::Bool(true)),
        "label": label,
        "open": DISCOVERY_OPEN_STATUSES.contains(&status),
        "optionCards": options.iter().enumerate().map(|(index, option)| discovery_option_card(option, index)).collect::<Vec<_>>(),
        "choiceLine": choice.as_ref().map(|(option, title, text, ..)| discovery_choice_line(option.map(js::number).as_deref(), title, text)),
    })
}

/// Ticket, workstream, its title, approval, card title and detail.
type WaitRow = (String, String, String, Option<String>, String, Option<String>);

/// By ticket: the first approval the run or investigation a discovering ticket waits on has pending.
pub async fn discovery_waits(db: &PgPool, task_ids: &[String]) -> sqlx::Result<HashMap<String, Value>> {
    let mut waits = HashMap::new();
    if task_ids.is_empty() {
        return Ok(waits);
    }
    let rows: Vec<WaitRow> = sqlx::query_as(
        "select t.id, a.workstream_id, w.title, a.approval_id, a.title, a.detail
           from project_tasks t
           join attention_items a on a.workstream_id = t.discovery->>'workstreamId' and a.kind = 'approval'
           join workstreams w on w.id = a.workstream_id and w.archived = false
          where t.id = any($1) and t.discovery->>'status' = 'discovering'
          order by a.created_at asc",
    )
    .bind(task_ids)
    .fetch_all(db)
    .await?;
    for (task_id, workstream_id, workstream_title, approval_id, title, detail) in rows {
        waits.entry(task_id).or_insert_with(|| {
            json!({ "workstreamId": workstream_id, "workstreamTitle": workstream_title, "approvalId": approval_id, "title": title, "detail": detail.unwrap_or_default() })
        });
    }
    Ok(waits)
}

/// A discovery waiting on an approval is shown as needing the user, with the approval it waits on, wherever the ticket is read.
pub fn with_discovery_wait(mut view: Value, wait: Option<&Value>) -> Value {
    if let (Some(map), Some(wait)) = (view.as_object_mut(), wait) {
        map.insert("waitingOn".into(), wait.clone());
        map.insert("label".into(), json!(DISCOVERY_WAITING_LABEL));
        map.insert("open".into(), json!(true));
    }
    view
}

pub fn discovery_choice_brief_from_row(row: &Map<String, Value>) -> Option<String> {
    if discovery_view_from_row(row).is_null() {
        return None;
    }
    let raw = as_json(row.get("discovery"));
    let choice = object(raw.get("choice"))?;
    let option = choice.get("option").and_then(Value::as_f64);
    Some(discovery_choice_brief(&as_options(raw.get("options")), &as_list(raw.get("constraints")), option, &js_text(choice.get("text"))))
}

/// A block or options open an approval and answer "pending"; the agent waits with `autopilot discovery wait`.
pub async fn record_discovery(db: &PgPool, run: &AgentRun, raw: &Value, can_ask: bool) -> Result<ToolAnswer> {
    let project_task_id = js_text(run.ws.get("project_task_id"));
    let task = match truthy_text(run.ws.get("project_task_id")) {
        Some(id) => sqlx::query("select * from project_tasks where id = $1").bind(id).fetch_optional(db).await?.map(|row| node_row(&row)),
        None => None,
    };
    let applies = task.as_ref().is_some_and(|task| task.get("kind").filter(|kind| !kind.is_null()).is_none_or(|kind| js_text(Some(kind)) != "design"));
    let current = task.as_ref().map(discovery_view_from_row).unwrap_or(Value::Null);
    let state = current.get("status").and_then(Value::as_str).zip(current.get("label").and_then(Value::as_str));
    if let Some(block) = discovery_record_block(applies, state) {
        return Ok(Err(Refusal::new(block)));
    }
    let Some(task) = task else { return Ok(Err(Refusal::new("Discovery has not started on this ticket."))) };
    let metadata = as_json(task.get("external_metadata"));
    let context = DiscoveryRecordContext {
        constraints: as_list(current.get("constraints")),
        asked: as_list(current.get("asked")),
        bug: current["bug"] == Value::Bool(true) || ticket_is_bug(metadata.get("labels"), task.get("objective")),
        can_ask,
    };
    let input = match check_discovery_record(raw, &context) {
        Ok(input) => input,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    let discovery = recorded_discovery(input, &context, &run.workstream_id, &js::now_iso());
    let request = discovery_request(&project_task_id, &discovery);
    let approval_id = request.as_ref().map(|_| new_id("apv"));
    let mut tx = db.begin().await?;
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1")
        .bind(js_text(task.get("id")))
        .bind(discovery.stored())
        .execute(&mut *tx)
        .await?;
    let mut recorded = json!({ "projectTaskId": project_task_id, "status": discovery.status, "message": discovery_message(&discovery) });
    let mut events = Vec::new();
    if let (Some(request), Some(approval_id)) = (&request, &approval_id) {
        sqlx::query(
            "insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
             values ($1,$2,$3,$4,$5,$6::jsonb,'pending')",
        )
        .bind(approval_id)
        .bind(&run.workstream_id)
        .bind(&run.task_id)
        .bind(&run.run_id)
        .bind(&request.action)
        .bind(&request.scope)
        .execute(&mut *tx)
        .await?;
        recorded["approvalId"] = json!(approval_id);
        events.push((
            "approval.requested",
            json!({
                "approvalId": approval_id,
                "runId": run.run_id,
                "action": request.action,
                "title": request.title,
                "detail": request.detail,
                "severity": "normal",
                "scope": request.scope,
            }),
        ));
    }
    events.insert(0, ("discovery.recorded", recorded));
    append_workstream(&mut tx, &run.workstream_id, &events, "worker").await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    let next = discovery_record_next(&discovery.status);
    Ok(Ok(match (request, approval_id) {
        (Some(request), Some(approval_id)) => json!({
            "status": discovery.status,
            "decision": "pending",
            "approvalId": approval_id,
            "message": format!("{next} {}", discovery_waiting(&request.action, &approval_id)),
        }),
        _ => json!({ "status": discovery.status, "message": next }),
    }))
}

/// Only engineering (feature) tickets are discovered.
fn discovery_applies(task: &Map<String, Value>) -> bool {
    task.get("kind").filter(|kind| !kind.is_null()).is_none_or(|kind| js_text(Some(kind)) != "design")
}

pub fn discovery_from_row(row: &Map<String, Value>) -> Option<ProjectTaskDiscovery> {
    let mut view = discovery_view_from_row(row);
    let map = view.as_object_mut()?;
    map.shift_remove("optionCards");
    map.shift_remove("choiceLine");
    if map.get("choice").and_then(|choice| choice.get("option")).and_then(Value::as_f64).is_some_and(|option| option.fract() != 0.0) {
        map["choice"]["option"] = Value::Null;
    }
    serde_json::from_value(view).ok()
}

/// A bug label from its tracker, or a report filed from the app.
pub fn task_is_bug(task: &Map<String, Value>) -> bool {
    let metadata = as_json(task.get("external_metadata"));
    ticket_is_bug(metadata.get("labels"), task.get("objective"))
}

fn discovery_prompt_text() -> String {
    format!(
        r##"## Discovery comes first

This is an engineering ticket, so this run starts with discovery. Do not write or change code yet.

1. Inspect the current state of the system and the access you have to it: read the relevant code, configuration, tests and anything the ticket depends on.
2. Record what you found, then act on your own conclusion:

    {a0} --input '{{"recommendation":"proceed","summary":"<what you found>","inspected":["<what you inspected>"],"risks":["<risk>"]}}'

Recommendations:
- `proceed`: the ticket can be implemented as specified. Everything you needed was inspected (`couldNotInspect` must be empty). Record it, then continue straight into implementation in this run.
- `options`: there are materially different ways to solve it, and the user must choose. Materially different means one leaves manual steps for a person (database operations, console clicks, a runbook) where another does not, or they carry clearly different risk, scope or repositories. Add `options`: two or more objects `{{"title":"<approach>","changes":"<what it changes>","manualSteps":["<each step a person still does by hand>"],"repositories":["<every repository it touches>"],"size":"small|medium|large","risk":"<its risk>","violates":["<a constraint the user stated that it breaks, quoted exactly>"]}}`. List every manual step; leave `manualSteps` empty only when nothing is left by hand. Include an approach the brief recommends, but do not leave out a sound one because the brief prefers another. Recording it shows the options in the workstream and waits for the user's choice with the run still open: do not end your turn. When the command prints the choice, implement that approach. If it prints that nobody has chosen yet, run the `{a1}` command it names to keep waiting. A single clear approach is `proceed`: do not ask the user to confirm it.
- `split`: the ticket should be split into several work packages to de-risk it. Add `packages`: at least two objects `{{"title":"<package>","risk":"<the risk this package removes>"}}`. Record it, then stop: end this run with a short summary. Do not implement anything. You never create the packages and never start them; the user decides whether to split as suggested, adjust the split or accept the risk.
- `blocked`: you asked for access you need and still cannot inspect it. Add `missingAccess` naming exactly what access is missing and `couldNotInspect` listing what you could not see. Recording it asks the user for that access and waits for their answer with the run still open: do not end your turn. When the command prints the answer, continue with it: inspect what you could not, then record discovery again. If it prints that nobody has answered yet, run the `{a2}` command it names to keep waiting. Stop only when the user declines. Never guess, never judge on an unverified picture, and never use the user's credentials to get further.

Ask before you say you have no access. A computer, an app on it, a live system, a login or Autopilot's own control plane is access you request with `autopilot investigate request` (see "Investigate where it happens"); the user approves it and the command waits for them. Request a target on a computer even when it is offline now. "No target is approved yet" or "the computer is offline" is not missing access until you have asked. Record `blocked` only once the user declined your request, or the access they approved still cannot reach what you need; a block without a request is refused unless `unrequestable` says why no request can give the access.

Record exactly once. The record is the ticket's discovery result; keep `inspected`, `couldNotInspect` and `risks` short and specific."##,
        a0 = DISCOVERY_RECORD_COMMAND,
        a1 = DISCOVERY_WAIT_COMMAND,
        a2 = DISCOVERY_WAIT_COMMAND,
    )
}

const REPRODUCTION_PROMPT: &str = r##"## Reproduce it first

This ticket is a bug. Before you change anything, observe the failure yourself, the way the user saw it, and record how in discovery as `reproduction`:

    "reproduction":{"how":"investigate","target":"<target>","command":"<what you ran>","observed":"<the output that shows the failure>"}

- `how` is `investigate` (an `autopilot investigate run` on the computer or app where it happens), `tool` (a tool call) or `test` (a test that fails before the change).
- A test that mocks the condition in question does not count on its own: reproduce it against the real thing where you can.
- The report names the computer and app where it happened: ask for a target there with `autopilot investigate request` before deciding you cannot reproduce it.
- If you still cannot reproduce it, do not guess: record `blocked` and name in `missingAccess` the access you need to reproduce it. That asks the user for it and waits for their answer; then reproduce it with what they gave you.

When you hand off, run the same reproduction again and pass its output to the pull request, so it shows the failure gone:

    autopilot pr open --title "<title>" --body "<what changed>" --reproduced "<the reproduction's output now>"

The pull request then carries the reproduction's before and after output. It is refused without it, or when the output is unchanged."##;

fn constraints_prompt(constraints: &[String]) -> String {
    if constraints.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = constraints.iter().map(|constraint| format!("- \"{constraint}\"")).collect();
    format!(
        "\n\nThe user stated constraints (the brief's \"Constraints you stated\"). Every option that breaks one lists it in `violates`, quoted exactly:\n{}",
        lines.join("\n")
    )
}

pub fn discovery_prompt(bug: bool, constraints: &[String]) -> String {
    let prompt = format!("{}{}", discovery_prompt_text(), constraints_prompt(constraints));
    if bug { format!("{prompt}\n\n{REPRODUCTION_PROMPT}") } else { prompt }
}

fn chosen_prompt(discovery: &ProjectTaskDiscovery, choice: &ProjectTaskDiscoveryChoice) -> String {
    let brief = discovery_choice_brief(&discovery.options, &discovery.constraints, choice.option.map(|option| option as f64), &choice.text);
    format!("## Discovery is done\n\n{brief}")
}

fn accepted_prompt(discovery: &ProjectTaskDiscovery) -> String {
    let accepted = discovery.decision.as_ref().map(|decision| decision.accepted.clone()).unwrap_or_default();
    let why = if discovery.recommendation.as_deref() == Some("split") {
        "Discovery recommended splitting this ticket. The user reviewed it and accepted the risk"
    } else {
        "Discovery could not settle this ticket on its own. The user reviewed it and chose to proceed"
    };
    let risks = if accepted.is_empty() {
        String::new()
    } else {
        format!("\n\nRisks accepted:\n{}", accepted.iter().map(|risk| format!("- {risk}")).collect::<Vec<_>>().join("\n"))
    };
    format!("## Discovery is done\n\n{why}, so implement the ticket as specified. Do not run discovery again and do not record a recommendation.{risks}")
}

fn open_prompt(discovery: &ProjectTaskDiscovery) -> String {
    let (title, detail) = discovery_attention(&discovery.status).unwrap_or(("undefined", "undefined"));
    let summary = if discovery.summary.is_empty() { String::new() } else { format!("\n\nDiscovery found: {}", discovery.summary) };
    let packages = if !discovery.packages.is_empty() {
        let lines: Vec<String> = discovery.packages.iter().enumerate().map(|(index, package)| format!("{}. {}", index + 1, package.title)).collect();
        format!("\n\nProposed packages:\n{}", lines.join("\n"))
    } else if !discovery.options.is_empty() {
        let lines: Vec<String> = discovery.options.iter().enumerate().map(|(index, option)| discovery_option_text(option, index)).collect();
        format!("\n\nApproaches to choose from:\n{}", lines.join("\n"))
    } else {
        String::new()
    };
    format!(
        "## Discovery is open\n\n{title}: {detail}{summary}{packages}\n\nThe decision is waiting on the user, and this workstream shows it as an action for them. Do not implement anything. Say that it is waiting and where the user decides, then stop."
    )
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiscoveryRun {
    pub prompt: String,
    pub attention: Option<Value>,
    pub superseded_workstream_id: Option<String>,
}

/// With `node_judges` the run is told what was decided but never discovers itself: the node is the only judge.
pub async fn prepare_discovery_run(db: &PgPool, project_task_id: Option<&str>, workstream_id: &str, brief: &str, node_judges: bool) -> sqlx::Result<DiscoveryRun> {
    let none = DiscoveryRun::default();
    let Some(project_task_id) = project_task_id.filter(|id| !id.is_empty()) else { return Ok(none) };
    let Some(task) = sqlx::query("select * from project_tasks where id = $1").bind(project_task_id).fetch_optional(db).await?.map(|row| node_row(&row)) else {
        return Ok(none);
    };
    if !discovery_applies(&task) {
        return Ok(none);
    }
    let current = discovery_from_row(&task);
    if let Some(current) = &current {
        match current.status.as_str() {
            "risk_accepted" => return Ok(DiscoveryRun { prompt: format!("\n\n{}", accepted_prompt(current)), ..none }),
            "option_chosen" if current.choice.is_some() => {
                return Ok(DiscoveryRun { prompt: format!("\n\n{}", chosen_prompt(current, current.choice.as_ref().expect("checked"))), ..none });
            }
            "split_proposed" | "options_proposed" => {
                return Ok(DiscoveryRun {
                    prompt: format!("\n\n{}", open_prompt(current)),
                    attention: Some(json!({ "projectTaskId": project_task_id, "status": current.status, "message": discovery_message(current) })),
                    ..none
                });
            }
            "discovering" | "blocked" | "needs_human" if !node_judges => {}
            _ => return Ok(none),
        }
    }
    if node_judges {
        return Ok(none);
    }
    let bug = task_is_bug(&task);
    let constraints = user_constraints(brief);
    let mut fresh = fresh_discovery("discovering", Some(workstream_id), bug, &js::now_iso());
    fresh.constraints = constraints.clone();
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1")
        .bind(project_task_id)
        .bind(fresh.stored())
        .execute(db)
        .await?;
    let superseded = current.as_ref().and_then(|current| {
        let retried = current.status == "blocked" || current.status == "needs_human";
        current.workstream_id.clone().filter(|id| retried && !id.is_empty() && id != workstream_id)
    });
    Ok(DiscoveryRun { prompt: format!("\n\n{}", discovery_prompt(bug, &constraints)), superseded_workstream_id: superseded, ..none })
}

/// When discovery reproduced the failure, the pull request must carry the same reproduction passing.
pub async fn prove_reproduction(db: &PgPool, project_task_id: Option<&str>, after: Option<&str>) -> sqlx::Result<Result<Option<String>, String>> {
    let task = match project_task_id {
        Some(id) => sqlx::query("select * from project_tasks where id = $1").bind(id).fetch_optional(db).await?.map(|row| node_row(&row)),
        None => None,
    };
    let Some(task) = task else { return Ok(Ok(None)) };
    let Some(mut discovery) = discovery_from_row(&task) else { return Ok(Ok(None)) };
    let Some(reproduction) = discovery.reproduction.clone() else { return Ok(Ok(None)) };
    if let Some(problem) = autopilot_contracts::discovery::reproduction_after_problem(&reproduction, after) {
        return Ok(Err(problem));
    }
    let output = js::trim(after.unwrap_or_default()).to_string();
    let mut proved = reproduction;
    proved.after = Some(output.clone());
    proved.proved_at = Some(js::now_iso());
    let section = autopilot_contracts::discovery::reproduction_handoff(&proved, &output);
    discovery.reproduction = Some(proved);
    let task_id = task.get("id").and_then(Value::as_str).unwrap_or_default();
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(task_id).bind(discovery.stored()).execute(db).await?;
    Ok(Ok(Some(section)))
}

pub fn access_request_line(body: &Map<String, Value>, result: &ToolAnswer) -> String {
    let word = |key: &str| body.get(key).and_then(Value::as_str).map(|text| js::trim(text).to_string()).unwrap_or_default();
    let or = |text: String, fallback: &str| if text.is_empty() { fallback.to_string() } else { text };
    let kind = word("kind").replace('-', "_");
    let name = or(word("name"), &word("target"));
    let on_computer = if word("computer").is_empty() { String::new() } else { format!(" on {}", word("computer")) };
    let what = match kind.as_str() {
        "control_plane" => "Autopilot control plane".to_string(),
        "identity" => format!("agent identity {} for {}", or(word("identity"), "(unnamed)"), or(word("environment"), "an environment")),
        "login" => format!("{} login{on_computer}", or(or(word("login"), &name), "a")),
        "system" => format!("{} through {}", or(name, "a live system"), or(word("grant"), "an environment")),
        _ => format!("{}{on_computer}", or(name, "a target")),
    };
    let outcome = match result {
        Err(refusal) => format!("refused: {}", refusal.error),
        Ok(fields) => match fields.get("state").and_then(Value::as_str) {
            Some("approved") => "approved".to_string(),
            Some("pending") => "asked the user".to_string(),
            state => or(state.map(|state| js::trim(state).to_string()).unwrap_or_default(), "asked"),
        },
    };
    format!("{what} · {outcome}")
}

/// Nothing is noted once discovery is recorded.
pub async fn note_access_request(db: &PgPool, project_task_id: &str, workstream_id: &str, line: &str) -> sqlx::Result<()> {
    let Some(task) = sqlx::query("select * from project_tasks where id = $1").bind(project_task_id).fetch_optional(db).await? else { return Ok(()) };
    let Some(mut current) = discovery_from_row(&node_row(&task)) else { return Ok(()) };
    if current.status != "discovering" || current.workstream_id.as_deref() != Some(workstream_id) {
        return Ok(());
    }
    current.asked.push(js::truncate(line, 400));
    let excess = current.asked.len().saturating_sub(20);
    current.asked.drain(..excess);
    current.updated_at = js::now_iso();
    sqlx::query("update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1").bind(project_task_id).bind(current.stored()).execute(db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_discovery_waiting_on_an_approval_needs_the_user_and_names_the_card() {
        let row = json!({ "kind": "feature", "discovery": { "status": "discovering", "workstreamId": "ws_inv", "updatedAt": "2026-12-14T10:00:00.000Z" } });
        let view = discovery_view_from_row(row.as_object().unwrap());
        assert_eq!((view["label"].as_str(), view["open"].as_bool()), (Some("Discovering"), Some(false)));
        assert_eq!(with_discovery_wait(view.clone(), None), view, "nothing pending, nothing changes");
        let wait = json!({ "workstreamId": "ws_inv", "workstreamTitle": "Discovery: x", "approvalId": "apv_1", "title": "Set up access to staging", "detail": "" });
        let waiting = with_discovery_wait(view, Some(&wait));
        assert_eq!((waiting["status"].as_str(), waiting["label"].as_str(), waiting["open"].as_bool()), (Some("discovering"), Some(DISCOVERY_WAITING_LABEL), Some(true)));
        assert_eq!(waiting["waitingOn"]["approvalId"], "apv_1");
    }
}
