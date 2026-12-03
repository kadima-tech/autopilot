//! A repeat report's investigation: as the ticket views carry it, and what a
//! run is told about it when its lease is granted. Port of
//! `investigationFromRow`, `repeatReportEarlier`, `investigationDue`,
//! `prepareInvestigationRun` and `investigationHandsOff` in
//! `apps/api/src/domain/repeat-report.ts`; recording the agent's note stays
//! there with the investigate tool.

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
