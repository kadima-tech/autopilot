//! What a change request says, and the planning ticket it delivers. Port of
//! `apps/api/src/domain/change-request.ts`, `delivery.ts`,
//! `withDesignReference` (`design-handoff.ts`) and `runSuppliedDesign`
//! (`run-task-snapshot.ts`), for the change requests this server opens
//! (`workstream_lifecycle.rs`). A ticket's identity is its tracker's
//! (`ticket` through the plugin host).

use std::sync::LazyLock;

use autopilot_contracts::js;
use regex::Regex;
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::plugin_host::{PluginHost, TrackerCall};

/// What a change request says: its title, body and draft state.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangeDraft {
    pub title: String,
    pub body: String,
    pub draft: bool,
}

/// What the agent asked for through `autopilot pr open`, if anything.
#[derive(Clone, Debug, Default)]
pub struct RequestedChange {
    pub title: Option<String>,
    pub body: Option<String>,
    pub draft: Option<bool>,
}

fn count(stats: &Value, key: &str) -> String {
    match stats.get(key) {
        None | Some(Value::Null) => "0".into(),
        other => js::to_string(other).unwrap_or_default(),
    }
}

/// `defaultChangeBody`: the platform's review body when the agent supplied none.
fn default_change_body(ws: &Map<String, Value>, summary: &str) -> String {
    let stats = stored_json(ws.get("stats").unwrap_or(&Value::Null));
    let objective = ws.get("objective").filter(|value| js::truthy(Some(value))).and_then(|value| js::to_string(Some(value))).unwrap_or_default();
    let branch = ws.get("branch").filter(|value| js::truthy(Some(value))).and_then(|value| js::to_string(Some(value)));
    let mut lines = vec![
        objective,
        String::new(),
        format!("**Run:** {}", if summary.is_empty() { "completed" } else { summary }),
        format!("**Diff:** {} files, +{} −{}", count(&stats, "filesChanged"), count(&stats, "additions"), count(&stats, "deletions")),
    ];
    if let Some(branch) = branch {
        lines.push(format!("**Branch:** `{branch}`"));
    }
    lines.extend([String::new(), "_Opened by Autopilot._".into()]);
    lines.join("\n")
}

/// `resolveChangeRequest`: the agent's own request wins; otherwise the workstream and run.
pub fn resolve_change_request(ws: &Map<String, Value>, summary: &str, requested: &RequestedChange) -> ChangeDraft {
    let title = requested
        .title
        .as_deref()
        .map(js::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| js::to_string(ws.get("title")).unwrap_or_default());
    let body = match requested.body.as_deref() {
        Some(body) if !js::trim(body).is_empty() => body.to_string(),
        _ => default_change_body(ws, summary),
    };
    ChangeDraft { title, body, draft: requested.draft.unwrap_or(false) }
}

/// `archivedChangeComment`: why Autopilot closed the change request of an archived workstream.
pub fn archived_change_comment(workstream_title: &str) -> String {
    [
        format!("Closed by Autopilot: the workstream \"{workstream_title}\" that opened this was archived, so the work is no longer going ahead here."),
        String::new(),
        "Restoring the workstream does not reopen this; reopen it here if the change is still wanted.".into(),
    ]
    .join("\n")
}

static DESIGN_REFERENCE_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^design: built from pinned design\s").expect("static pattern"));

fn lines_without(body: &str, line: &Regex) -> String {
    body.split('\n').map(|part| part.strip_suffix('\r').unwrap_or(part)).filter(|part| !line.is_match(js::trim(part))).collect::<Vec<_>>().join("\n").trim_end().to_string()
}

/// `withDesignReference` over `runSuppliedDesign`: stamp the pinned design the run was supplied.
pub fn with_design_reference(change: ChangeDraft, run: &Map<String, Value>) -> ChangeDraft {
    let snapshot = stored_json(run.get("context_snapshot").unwrap_or(&Value::Null));
    let Some(design) = snapshot.get("design").filter(|design| js::truthy(design.get("versionId"))) else { return change };
    let text = |key: &str| js::to_string(design.get(key)).unwrap_or_else(|| "undefined".into());
    let line = format!(
        "Design: built from pinned design `{}` (version {} of review `{}`, \"{}\")",
        text("versionId"),
        text("version"),
        text("reviewId"),
        text("title")
    );
    let body = lines_without(&change.body, &DESIGN_REFERENCE_LINE);
    let body = [body, line].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
    ChangeDraft { body, ..change }
}

static CLOSING_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:closes|fixes|part of|refs)\s+(?:#\d+|[a-z0-9_.-]+/[a-z0-9_.-]+#\d+|[a-z][a-z0-9_]*-\d+)\s*$").expect("static pattern")
});
static TICKET_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^ticket:\s").expect("static pattern"));

/// `withDeliveryTicket`: the ticket's reference in the title, its link and the tracker's closing phrase in the body.
fn with_delivery_ticket(change: ChangeDraft, ticket: &Map<String, Value>, partial: bool) -> ChangeDraft {
    let text = |key: &str| js::to_string(ticket.get(key)).unwrap_or_default();
    let reference = text("reference");
    let title = if change.title.contains(&reference) { change.title.clone() } else { format!("{} ({reference})", change.title) };
    let body = lines_without(&change.body, &CLOSING_LINE);
    let ticket_line = match ticket.get("url").filter(|url| js::truthy(Some(url))) {
        Some(url) => format!("Ticket: [{reference}]({})", js::to_string(Some(url)).unwrap_or_default()),
        None => format!("Ticket: {reference}"),
    };
    let has_ticket_line = TICKET_LINE.is_match(&body);
    let mut parts = vec![body];
    if !has_ticket_line {
        parts.extend([String::new(), ticket_line]);
    }
    parts.extend([String::new(), text(if partial { "partOf" } else { "closes" })]);
    ChangeDraft { title, body: js::trim(&parts.join("\n")).to_string(), ..change }
}

/// `isPartialDelivery`: another open workstream on the same ticket still has undelivered work.
async fn is_partial_delivery(db: &PgPool, workstream_id: &str, project_task_id: &str) -> sqlx::Result<bool> {
    let open: i64 = sqlx::query_scalar(
        "select count(*) from workstreams where project_task_id = $1 and id <> $2 and archived = false and status not in ('done', 'cancelled')",
    )
    .bind(project_task_id)
    .bind(workstream_id)
    .fetch_one(db)
    .await?;
    Ok(open > 0)
}

/// The ticket template applied to a change request of a workstream started from a tracker's ticket.
pub async fn with_ticket(db: &PgPool, host: &PluginHost, change: ChangeDraft, ws: &Map<String, Value>, repository_slug: Option<&str>) -> anyhow::Result<ChangeDraft> {
    let Some(task_id) = ws.get("project_task_id").and_then(Value::as_str).filter(|id| !id.is_empty()) else { return Ok(change) };
    let task: Option<Value> = sqlx::query_scalar("select to_jsonb(t) from project_tasks t where id = $1").bind(task_id).fetch_optional(db).await?;
    let Some(task) = task else { return Ok(change) };
    let provider = js::to_string(task.get("external_source").filter(|source| !source.is_null())).unwrap_or_default();
    if provider.is_empty() {
        return Ok(change);
    }
    let slug = repository_slug.map_or(Value::Null, |slug| Value::String(slug.into()));
    let ticket = host.tracker_call(&provider, "ticket", vec![task, slug], TrackerCall::default()).await.ok();
    let Some(ticket) = ticket.as_ref().and_then(Value::as_object) else { return Ok(change) };
    let workstream_id = js::to_string(ws.get("id")).unwrap_or_default();
    let partial = is_partial_delivery(db, &workstream_id, task_id).await?;
    Ok(with_delivery_ticket(change, ticket, partial))
}

/// `advanceProjectTaskForDelivery`: move a ticket forward on a real delivery event; true when it moved.
pub async fn advance_project_task_for_delivery(db: &PgPool, task_id: Option<&str>, next: &str) -> sqlx::Result<bool> {
    let Some(task_id) = task_id.filter(|id| !id.is_empty()) else { return Ok(false) };
    let current: Option<Option<String>> = sqlx::query_scalar("select status from project_tasks where id = $1").bind(task_id).fetch_optional(db).await?;
    let Some(current) = current else { return Ok(false) };
    let current = current.unwrap_or_default();
    let allowed: &[&str] = if next == "done" { &["backlog", "planned", "in_progress", "in_review"] } else { &["backlog", "planned", "in_progress"] };
    if current == next || current == "cancelled" || !allowed.contains(&current.as_str()) {
        return Ok(false);
    }
    sqlx::query(
        "update project_tasks set status = $2, sort_order = (select coalesce(max(sort_order), -1) + 1 from project_tasks where status = $2), updated_at = now()
          where id = $1",
    )
    .bind(task_id)
    .bind(next)
    .execute(db)
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ws() -> Map<String, Value> {
        json!({ "title": "Fix it", "objective": "Make it work", "branch": "fix/it", "stats": { "filesChanged": 2, "additions": 3, "deletions": 1 } })
            .as_object()
            .cloned()
            .unwrap()
    }

    #[test]
    fn the_agents_request_wins_over_the_platform_body() {
        let resolved = resolve_change_request(&ws(), "Done", &RequestedChange::default());
        assert_eq!(resolved.title, "Fix it");
        assert_eq!(resolved.body, "Make it work\n\n**Run:** Done\n**Diff:** 2 files, +3 −1\n**Branch:** `fix/it`\n\n_Opened by Autopilot._");
        let requested = RequestedChange { title: Some("  Better  ".into()), body: Some("Mine".into()), draft: Some(true) };
        assert_eq!(resolve_change_request(&ws(), "", &requested), ChangeDraft { title: "Better".into(), body: "Mine".into(), draft: true });
    }

    #[test]
    fn a_linear_ticket_uses_its_key_and_the_fixes_phrase() {
        let ticket = json!({ "reference": "ENG-123", "url": "https://linear.app/acme/issue/ENG-123", "closes": "Fixes ENG-123", "partOf": "Refs ENG-123" });
        let change = ChangeDraft { title: "Ship onboarding".into(), body: "Implements onboarding.".into(), draft: false };
        let applied = with_delivery_ticket(change.clone(), ticket.as_object().unwrap(), false);
        assert_eq!(applied.title, "Ship onboarding (ENG-123)");
        assert_eq!(applied.body, "Implements onboarding.\n\nTicket: [ENG-123](https://linear.app/acme/issue/ENG-123)\n\nFixes ENG-123");
        assert!(with_delivery_ticket(change, ticket.as_object().unwrap(), true).body.ends_with("\nRefs ENG-123"));
    }

    #[test]
    fn a_ticket_replaces_a_stale_closing_line() {
        let ticket = json!({ "reference": "#4", "url": "https://x/4", "closes": "Closes #4", "partOf": "Part of #4" });
        let change = ChangeDraft { title: "Fix".into(), body: "Body\nFixes #9".into(), draft: false };
        let applied = with_delivery_ticket(change, ticket.as_object().unwrap(), true);
        assert_eq!(applied.title, "Fix (#4)");
        assert_eq!(applied.body, "Body\n\nTicket: [#4](https://x/4)\n\nPart of #4");
    }

    #[test]
    fn the_supplied_design_is_stamped_once() {
        let run = json!({ "context_snapshot": { "design": { "reviewId": "r", "versionId": "v", "version": 2, "title": "T" } } });
        let change = ChangeDraft { title: "x".into(), body: "Body\nDesign: built from pinned design `old`".into(), draft: false };
        let stamped = with_design_reference(change, run.as_object().unwrap());
        assert_eq!(stamped.body, "Body\n\nDesign: built from pinned design `v` (version 2 of review `r`, \"T\")");
    }
}
