//! What a discovery turn reads from the control plane: the playbook, this ticket and its earlier discovery, other tickets, workstreams with their latest run, and the computers.

use anyhow::Result;
use autopilot_contracts::js;
use serde_json::Value;
use sqlx::PgPool;

use crate::domain::app_settings::effective_configuration;
use crate::domain::project_playbook::{playbook_prompt, playbook_records, project_playbook};

pub const PROJECT_STATE_HEADING: &str = "## Project state (from the control plane)";
const ROWS_MAX: i64 = 15;

/// A workstream: id, title, kind, status, ticket, its latest run's status and that run's error or summary.
type WorkRow = (String, String, String, String, Option<String>, Option<String>, Option<String>);
/// A computer: id, name, os, arch, approval and when it was last seen.
type ComputerRow = (String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>);
/// Characters of one run's summary or error.
const NOTE_MAX: usize = 240;
/// The digest's share of a turn objective, which holds at most 16000 characters.
pub const PROJECT_STATE_MAX: usize = 7000;

fn one_line(text: &str, max: usize) -> String {
    js::truncate(&text.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

fn listed(title: &str, lines: Vec<String>, none: &str) -> String {
    if lines.is_empty() {
        format!("### {title}\n{none}")
    } else {
        format!("### {title}\n{}", lines.join("\n"))
    }
}

fn earlier_discovery(stored: Option<&Value>) -> Vec<String> {
    let Some(discovery) = stored.filter(|value| value.is_object()) else { return vec!["No earlier discovery.".into()] };
    let text = |key: &str| discovery.get(key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(|text| one_line(text, 600));
    let list = |key: &str| discovery.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(|item| one_line(item, 200)).collect::<Vec<_>>();
    let mut lines = vec![format!("Earlier discovery: {}", text("status").unwrap_or_else(|| "none".into()))];
    lines.extend(text("summary").map(|summary| format!("Found: {summary}")));
    lines.extend(text("missingAccess").map(|missing| format!("Asked for: {missing}")));
    let unread = list("couldNotInspect");
    if !unread.is_empty() {
        lines.push(format!("Could not inspect then: {}", unread.join("; ")));
    }
    lines
}

/// The digest, cut at `PROJECT_STATE_MAX`.
pub async fn project_state(db: &PgPool, project_id: &str, task_id: &str) -> Result<String> {
    let stored: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?.flatten();
    let configuration = Value::Object(effective_configuration(db, &stored.unwrap_or(Value::Null)).await?);
    let playbook = playbook_prompt(&project_playbook(&configuration), &playbook_records(&configuration));
    let playbook = if playbook.trim().is_empty() { "### Playbook\nThe project has no playbook entries.".to_string() } else { format!("### Playbook{playbook}") };

    let ticket: Option<(String, Option<Value>)> =
        sqlx::query_as("select status, discovery from project_tasks where id = $1").bind(task_id).fetch_optional(db).await?;
    let mut this_ticket = Vec::new();
    if let Some((status, discovery)) = ticket {
        this_ticket.push(format!("Status: {status}"));
        this_ticket.extend(earlier_discovery(discovery.map(|value| crate::db::stored_json(&value)).as_ref()));
    }

    let others: Vec<(String, String, String)> = sqlx::query_as(
        "select id, title, status from project_tasks where project_id = $1 and id <> $2 and status <> 'done' order by updated_at desc limit $3",
    )
    .bind(project_id)
    .bind(task_id)
    .bind(ROWS_MAX)
    .fetch_all(db)
    .await?;
    let others = others.into_iter().map(|(id, title, status)| format!("- {id} \"{}\": {status}", one_line(&title, 120))).collect();

    let work: Vec<WorkRow> = sqlx::query_as(
        "select w.id, w.title, w.kind, w.status, w.project_task_id, r.status, coalesce(nullif(r.error, ''), r.summary)
           from workstreams w
           left join lateral (select status, error, summary from runs where workstream_id = w.id order by created_at desc limit 1) r on true
          where w.project_id = $1 and w.archived = false
          order by w.updated_at desc limit $2",
    )
    .bind(project_id)
    .bind(ROWS_MAX)
    .fetch_all(db)
    .await?;
    let work = work
        .into_iter()
        .map(|(id, title, kind, status, ticket, run, note)| {
            let ticket = ticket.filter(|ticket| !ticket.is_empty()).map(|ticket| format!(", ticket {ticket}")).unwrap_or_default();
            let run = run.map(|run| format!("; latest run {run}{}", note.filter(|note| !note.trim().is_empty()).map(|note| format!(": {}", one_line(&note, NOTE_MAX))).unwrap_or_default())).unwrap_or_default();
            format!("- {id} \"{}\" ({kind}, {status}{ticket}){run}", one_line(&title, 120))
        })
        .collect();

    let computers: Vec<ComputerRow> = sqlx::query_as(
        "select id, name, os, arch, approval_state, last_seen::text from runtimes where removed_at is null order by name asc limit $1",
    )
    .bind(ROWS_MAX)
    .fetch_all(db)
    .await?;
    let computers = computers
        .into_iter()
        .map(|(id, name, os, arch, approval, seen)| {
            let platform = [os, arch].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/");
            let name = name.filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
            format!("- {name} ({id}): {}, {}, last seen {}", if platform.is_empty() { "platform unknown" } else { &platform }, approval.unwrap_or_else(|| "unknown".into()), seen.unwrap_or_else(|| "never".into()))
        })
        .collect();

    let state = [
        PROJECT_STATE_HEADING.to_string(),
        "Read this instead of asking for it; it was current when this turn was queued. What a computer can do (its tools, Docker, network) is not listed: ask for it under `investigations`.".to_string(),
        playbook,
        listed("This ticket", this_ticket, "Not found."),
        listed("Other open tickets", others, "None."),
        listed("Open workstreams", work, "None."),
        listed("Computers", computers, "None registered."),
    ]
    .join("\n\n");
    Ok(js::truncate(&state, PROJECT_STATE_MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_earlier_blocked_discovery_is_read_back_with_what_it_asked_for() {
        let lines = earlier_discovery(Some(&json!({ "status": "blocked", "summary": "Needs CI.", "missingAccess": "gh", "couldNotInspect": ["CI on main", "playbook"] })));
        assert_eq!(lines, vec!["Earlier discovery: blocked", "Found: Needs CI.", "Asked for: gh", "Could not inspect then: CI on main; playbook"]);
        assert_eq!(earlier_discovery(None), vec!["No earlier discovery."]);
    }

    #[test]
    fn notes_are_one_line() {
        assert_eq!(one_line("a\n  b\tc", 10), "a b c");
        assert_eq!(listed("T", Vec::new(), "None."), "### T\nNone.");
    }
}
