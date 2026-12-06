//! A repeat report's investigation: as the ticket views carry it, and what a
//! run is told about it when its lease is granted. Port of
//! `investigationFromRow`, `repeatReportEarlier`, `investigationDue`,
//! `prepareInvestigationRun`, `investigationHandsOff` and the agent's note
//! (`recordInvestigationNote`) in `apps/plugin-host/src/domain/repeat-report.ts`.

use autopilot_contracts::js;
use autopilot_contracts::repeat_report::{investigation_is_open, investigation_message, investigation_state_label, repeat_report_of};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::domain::discovery::{as_list, js_text, truthy_text};

/// The stored investigation with its label, or null when the ticket has none.
pub fn investigation_from_row(row: &Map<String, Value>) -> Value {
    if js_text(row.get("kind")).as_str() == "design" {
        return Value::Null;
    }
    let raw = row.get("investigation").map_or(Value::Null, crate::db::stored_json);
    let Some(raw) = raw.as_object() else { return Value::Null };
    let Some((status, label)) = raw.get("status").and_then(Value::as_str).and_then(|status| Some((status, investigation_state_label(status)?))) else {
        return Value::Null;
    };
    json!({
        "status": status,
        "earlier": as_list(raw.get("earlier")),
        "whyEarlierFixesDidNotHold": js_text(raw.get("whyEarlierFixesDidNotHold")),
        "evidence": as_list(raw.get("evidence")),
        "missingAccess": truthy_text(raw.get("missingAccess")),
        "workstreamId": truthy_text(raw.get("workstreamId")),
        "updatedAt": js_text(raw.get("updatedAt")),
        "label": label,
        "open": investigation_is_open(status),
    })
}

const CLAIMED_FIXED: &[&str] = &["in_review", "done"];
const EARLIER_MAX: usize = 10;
pub const INVESTIGATION_NOTE_COMMAND: &str = "autopilot investigate note";
/// What a start says when the ticket's first run is an investigation.
pub const INVESTIGATION_START_NOTE: &str =
    "This ticket repeats a failure an earlier ticket claimed to fix, so its first run investigates why the earlier fixes didn't hold before any code changes.";
/// Discovery states that mean engineering work on the ticket is already under way.
const ENGINEERING_UNDER_WAY: &[&str] = &["proceed", "risk_accepted", "split_recorded"];

/// What a run on a ticket is told about its investigation (`prepareInvestigationRun`).
#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationRun {
    /// `investigate` (this run is the investigation), `brief` (it starts from the note) or `none`.
    pub kind: &'static str,
    pub prompt: String,
}

fn investigation_prompt(earlier: &[String]) -> String {
    format!(
        r#"

## Investigation comes first

This ticket reports a failure that earlier work already claimed to fix ({a0}). This run is an investigation, not a fix: do not change code and do not open a pull request. There is no discovery step in this run.

1. Look where the failure happens with `autopilot investigate` (see "Investigate where it happens"): find the computer and the app, request a target, read its logs and state, run read-only commands, or watch while the user reproduces it. Read what the earlier attempts' pull requests changed.
2. Write on the ticket why the earlier fixes didn't hold, with what investigate showed:

    {a1} --why "<why the earlier fixes didn't hold>" --evidence "<what investigate showed>" [--evidence "<more>"]

   The note is refused until this run has used `autopilot investigate read`, `run` or `watch`. If you cannot reach where the failure happens, record exactly what access is missing instead, then stop:

    {a2} --missing-access "<the access you need>"

3. Stop. The platform starts the engineering run with your note in its brief."#,
        a0 = earlier.join(", "),
        a1 = INVESTIGATION_NOTE_COMMAND,
        a2 = INVESTIGATION_NOTE_COMMAND,
    )
}

fn investigation_brief(investigation: &Value) -> String {
    format!(
        r#"

## Why the earlier fixes didn't hold (investigation)

An investigation run looked where this failure happens before any code was changed, and wrote this on the ticket. Start from it: fix the cause it found, and show that the failure it observed no longer happens.

{a0}"#,
        a0 = investigation_message(investigation),
    )
}

async fn ticket_row(db: &PgPool, sql: &str, project_task_id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    Ok(sqlx::query(sql).bind(project_task_id).fetch_optional(db).await?.as_ref().map(crate::db::node_row))
}

/// `repeatReportEarlier`: the earlier attempts a ticket repeats, in words
/// ("#573 Capture fails"), or `None` when it is not a repeat report.
pub async fn repeat_report_earlier(db: &PgPool, task: &Map<String, Value>) -> sqlx::Result<Option<Vec<String>>> {
    if js_text(task.get("kind")).as_str() == "design" {
        return Ok(None);
    }
    let objective = task.get("objective").filter(|value| !value.is_null()).map(|value| js_text(Some(value))).unwrap_or_default();
    let Some(report) = repeat_report_of(&objective) else { return Ok(None) };
    let project_id = js_text(task.get("project_id"));
    let mut earlier: Vec<String> = Vec::new();
    let named: Vec<i64> = report.earlier_issues.iter().copied().take(EARLIER_MAX).collect();
    if !named.is_empty() {
        let numbers: Vec<i32> = named.iter().map(|number| i32::try_from(*number).unwrap_or(i32::MAX)).collect();
        let rows: Vec<(Option<i32>, Option<String>)> =
            sqlx::query_as("select external_number, title from project_tasks where project_id = $1 and external_number = any($2::int[])")
                .bind(&project_id)
                .bind(&numbers)
                .fetch_all(db)
                .await?;
        let titles: std::collections::HashMap<i64, String> =
            rows.into_iter().filter_map(|(number, title)| Some((i64::from(number?), title.unwrap_or_default()))).collect();
        for number in &named {
            earlier.push(match titles.get(number).filter(|title| !title.is_empty()) {
                Some(title) => format!("#{number} {title}"),
                None => format!("#{number}"),
            });
        }
    }
    if let Some(symptom) = &report.symptom {
        let claimed: Vec<String> = CLAIMED_FIXED.iter().map(|state| state.to_string()).collect();
        let rows: Vec<(Option<String>, Option<i32>)> = sqlx::query_as(&format!(
            "select title, external_number from project_tasks
              where project_id = $1 and id <> $2 and status = any($3::text[]) and position($4 in objective) > 0
              order by created_at asc limit {EARLIER_MAX}"
        ))
        .bind(&project_id)
        .bind(js_text(task.get("id")))
        .bind(&claimed)
        .bind(symptom)
        .fetch_all(db)
        .await?;
        for (title, number) in rows {
            let title = title.unwrap_or_default();
            match number.map(i64::from) {
                Some(number) if named.contains(&number) => continue,
                Some(number) => earlier.push(format!("#{number} {title}")),
                None => earlier.push(title),
            }
        }
    }
    Ok((!earlier.is_empty()).then_some(earlier))
}

/// `investigationDue`: the earlier attempts a ticket's next run must
/// investigate, or `None` when its next run is not an investigation.
pub async fn investigation_due(db: &PgPool, task: &Map<String, Value>) -> sqlx::Result<Option<Vec<String>>> {
    if js_text(task.get("kind")).as_str() == "design" {
        return Ok(None);
    }
    let current = investigation_from_row(task);
    if current["status"] == "recorded" {
        return Ok(None);
    }
    if current.is_null() {
        let discovery = crate::domain::discovery::discovery_view_from_row(task);
        if discovery["status"].as_str().is_some_and(|status| ENGINEERING_UNDER_WAY.contains(&status)) {
            return Ok(None);
        }
    }
    let earlier = match repeat_report_earlier(db, task).await? {
        Some(earlier) => Some(earlier),
        None => current.get("earlier").map(|earlier| as_list(Some(earlier))),
    };
    Ok(earlier.filter(|earlier| !earlier.is_empty()))
}

/// `prepareInvestigationRun`: what a run on this ticket is told about the
/// investigation, called when the lease is granted. Marks the ticket
/// `investigating` when this run is the investigation.
pub async fn prepare_investigation_run(db: &PgPool, project_task_id: Option<&str>, workstream_id: &str) -> sqlx::Result<InvestigationRun> {
    let none = InvestigationRun { kind: "none", prompt: String::new() };
    let Some(project_task_id) = project_task_id.filter(|id| !id.is_empty()) else { return Ok(none) };
    let Some(task) = ticket_row(db, "select * from project_tasks where id = $1", project_task_id).await? else { return Ok(none) };
    let current = investigation_from_row(&task);
    if current["status"] == "recorded" {
        return Ok(InvestigationRun { kind: "brief", prompt: investigation_brief(&current) });
    }
    let Some(earlier) = investigation_due(db, &task).await? else { return Ok(none) };
    let stored = json!({
        "status": "investigating",
        "earlier": earlier,
        "whyEarlierFixesDidNotHold": "",
        "evidence": [],
        "missingAccess": null,
        "workstreamId": workstream_id,
        "updatedAt": js::now_iso(),
    });
    sqlx::query("update project_tasks set investigation = $2::jsonb, updated_at = now() where id = $1")
        .bind(project_task_id)
        .bind(&stored)
        .execute(db)
        .await?;
    Ok(InvestigationRun { kind: "investigate", prompt: investigation_prompt(&earlier) })
}

/// `investigationHandsOff`: whether this workstream's investigation is
/// recorded, so the engineering run starts once its run has ended.
pub async fn investigation_hands_off(db: &PgPool, project_task_id: Option<&str>, workstream_id: &str) -> sqlx::Result<bool> {
    let Some(project_task_id) = project_task_id.filter(|id| !id.is_empty()) else { return Ok(false) };
    let Some(task) = ticket_row(db, "select kind, investigation from project_tasks where id = $1", project_task_id).await? else { return Ok(false) };
    let investigation = investigation_from_row(&task);
    Ok(investigation["status"] == "recorded" && investigation["workstreamId"].as_str() == Some(workstream_id))
}

const INVESTIGATION_TEXT_MAX: usize = 8000;
const INVESTIGATION_ITEM_MAX: usize = 1000;
const INVESTIGATION_LIST_MAX: usize = 20;

/// What the investigation run records (`InvestigationNoteSchema`).
struct InvestigationNote {
    why: String,
    evidence: Vec<String>,
    missing_access: Option<String>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// A trimmed string within `max`, as `z.string().trim().max(max)` reads it; the error is zod's first issue.
fn note_string(value: &Value, path: &str, min: usize, max: usize) -> Result<String, String> {
    let Some(text) = value.as_str() else { return Err(format!("{path} Invalid input: expected string, received {}", received(value))) };
    let text = js::trim(text).to_string();
    if utf16_len(&text) < min {
        return Err(format!("{path} Too small: expected string to have >={min} characters"));
    }
    if utf16_len(&text) > max {
        return Err(format!("{path} Too big: expected string to have <={max} characters"));
    }
    Ok(text)
}

fn parse_investigation_note(raw: &Map<String, Value>) -> Result<InvestigationNote, String> {
    let why = match raw.get("why") {
        None => String::new(),
        Some(value) => note_string(value, "why", 0, INVESTIGATION_TEXT_MAX)?,
    };
    let evidence = match raw.get("evidence") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            let evidence =
                items.iter().enumerate().map(|(index, item)| note_string(item, &format!("evidence.{index}"), 1, INVESTIGATION_ITEM_MAX)).collect::<Result<Vec<_>, _>>()?;
            if evidence.len() > INVESTIGATION_LIST_MAX {
                return Err(format!("evidence Too big: expected array to have <={INVESTIGATION_LIST_MAX} items"));
            }
            evidence
        }
        Some(other) => return Err(format!("evidence Invalid input: expected array, received {}", received(other))),
    };
    let missing_access = raw.get("missingAccess").map(|value| note_string(value, "missingAccess", 0, INVESTIGATION_ITEM_MAX)).transpose()?;
    Ok(InvestigationNote { why, evidence, missing_access })
}

/// Whether this run made an investigate call that looked at the target (a read, a command or a watch).
async fn investigated_in_run(db: &PgPool, workstream_id: &str, run_id: &str) -> sqlx::Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(
        "select 1 from events
          where workstream_id = $1 and type = 'tool.call'
            and payload->>'name' = 'investigate' and payload->>'runId' = $2
          limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    Ok(found.is_some())
}

/// A recorded note: the ticket's investigation, its account for the conversation, and what the agent does next.
pub struct RecordedNote {
    pub status: String,
    pub message: String,
    pub next: String,
}

/// `recordInvestigationNote`: the investigation run's note (`autopilot investigate note`).
/// Refused on any other run, before the run has looked with `investigate`,
/// without saying why the earlier fixes didn't hold, and once recorded.
pub async fn record_investigation_note(db: &PgPool, project_task_id: Option<&str>, workstream_id: &str, run_id: &str, raw: &Map<String, Value>) -> sqlx::Result<Result<RecordedNote, String>> {
    let task = match project_task_id.filter(|id| !id.is_empty()) {
        Some(id) => ticket_row(db, "select * from project_tasks where id = $1", id).await?,
        None => None,
    };
    let current = task.as_ref().map(investigation_from_row).unwrap_or(Value::Null);
    let (Some(task), Some(current)) = (task, current.as_object().cloned()) else {
        return Ok(Err("This run is not an investigation of a repeat report, so there is no note to write.".into()));
    };
    if current.get("status").and_then(Value::as_str) != Some("investigating") || current.get("workstreamId").and_then(Value::as_str) != Some(workstream_id) {
        let recorded = current.get("status").and_then(Value::as_str) == Some("recorded");
        return Ok(Err(if recorded { "The investigation note is already on the ticket. Stop now." } else { "This run is not the ticket's investigation run." }.into()));
    }
    let input = match parse_investigation_note(raw) {
        Ok(input) => input,
        Err(issue) => return Ok(Err(format!("Invalid investigation note: {issue}").trim().to_string())),
    };
    let missing = input.missing_access.filter(|access| !access.is_empty());
    let blocked = missing.is_some();
    if !blocked {
        if input.why.is_empty() {
            return Ok(Err("Say why the earlier fixes didn't hold (--why), or name the missing access (--missing-access).".into()));
        }
        if !investigated_in_run(db, workstream_id, run_id).await? {
            return Ok(Err("Investigate first: this run has not used `autopilot investigate read`, `run` or `watch`. Look where the failure happens, then write the note. If you cannot reach it, record --missing-access.".into()));
        }
    }
    let status = if blocked { "blocked" } else { "recorded" };
    let stored = json!({
        "status": status,
        "earlier": current.get("earlier").cloned().unwrap_or_else(|| json!([])),
        "whyEarlierFixesDidNotHold": if blocked { String::new() } else { input.why },
        "evidence": if blocked { Vec::new() } else { input.evidence },
        "missingAccess": missing,
        "workstreamId": current.get("workstreamId").cloned().unwrap_or(Value::Null),
        "updatedAt": js::now_iso(),
    });
    let task_id = js_text(task.get("id"));
    sqlx::query("update project_tasks set investigation = $2::jsonb, updated_at = now() where id = $1").bind(&task_id).bind(&stored).execute(db).await?;
    let next = if blocked {
        "Recorded. Stop now: nothing is implemented until the access is supplied and the ticket is started again."
    } else {
        "Recorded on the ticket. Stop now: the platform starts the engineering run with this note when this run ends."
    };
    Ok(Ok(RecordedNote { status: status.into(), message: investigation_message(&stored), next: next.into() }))
}
