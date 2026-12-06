//! What the board's start checks before a worker starts. Port of
//! `apps/plugin-host/src/domain/project-task-start.ts`, which stays for the
//! TypeScript callers that still start work in process (planning, the MCP
//! endpoint, voice).

use autopilot_contracts::js;
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, Row};

/// A recorded design skip on a ticket row (`designSkipFromRow`), or null.
pub fn design_skip_from_row(row: &Map<String, Value>) -> Value {
    let Some(at) = row.get("design_skipped_at").filter(|at| !at.is_null()) else { return Value::Null };
    let text = |key: &str| js::to_string(row.get(key)).unwrap_or_default();
    json!({ "reason": text("design_skip_reason"), "skippedBy": text("design_skipped_by"), "skippedAt": at })
}

/// The design ticket a feature still waits on (`ProjectTaskDesignBlock`).
pub struct DesignBlock {
    pub design_task_title: String,
    pub stage: Option<String>,
}

impl DesignBlock {
    /// `projectTaskDesignBlockMessage`.
    pub fn message(&self) -> String {
        let place = self.stage.as_deref().map_or_else(|| "not started".to_string(), |stage| format!("stage {stage}"));
        format!(
            "This ticket is blocked by design \"{}\" ({place}). Approve the design and pin its spec before starting a worker.",
            self.design_task_title
        )
    }
}

/// Only an existing, non-cancelled design ticket blocks, until its review is
/// approved, handed off or pins a spec, or the feature carries the spec or a skip.
pub async fn design_block(db: &mut PgConnection, task: &sqlx::postgres::PgRow) -> sqlx::Result<Option<DesignBlock>> {
    let kind: Option<String> = task.try_get("kind")?;
    if kind.as_deref().unwrap_or("feature") == "design" {
        return Ok(None);
    }
    let spec: Option<String> = task.try_get("design_spec_version_id")?;
    if spec.is_some_and(|spec| !js::trim(&spec).is_empty()) {
        return Ok(None);
    }
    if task.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("design_skipped_at")?.is_some() {
        return Ok(None);
    }
    let task_id: String = task.try_get("id")?;
    let Some(design) = sqlx::query(
        "select id, title, status from project_tasks where kind = 'design' and design_for_task_id = $1 order by created_at asc limit 1",
    )
    .bind(&task_id)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(None);
    };
    if design.try_get::<String, _>("status")? == "cancelled" {
        return Ok(None);
    }
    let review = sqlx::query(
        "select status, stage, pinned_spec_version_id from design_reviews
          where project_task_id = $1 or design_for_task_id = $2
          order by updated_at desc limit 1",
    )
    .bind(design.try_get::<String, _>("id")?)
    .bind(&task_id)
    .fetch_optional(&mut *db)
    .await?;
    let mut stage = None;
    if let Some(review) = review {
        if review.try_get::<Option<String>, _>("pinned_spec_version_id")?.is_some() {
            return Ok(None);
        }
        let status: Option<String> = review.try_get("status")?;
        if matches!(status.as_deref().unwrap_or("in_progress"), "approved" | "handed_off") {
            return Ok(None);
        }
        stage = review.try_get("stage")?;
    }
    Ok(Some(DesignBlock { design_task_title: design.try_get::<Option<String>, _>("title")?.unwrap_or_default(), stage }))
}

pub async fn blocked_by_design(db: &mut PgConnection, task: &sqlx::postgres::PgRow) -> sqlx::Result<bool> {
    Ok(design_block(db, task).await?.is_some())
}

/// The workstream that owns a ticket (`activeProjectTaskWork`): an active
/// one, or one whose execution approval is pending, so two quick drops cannot
/// both start a worker.
pub struct ActiveWork {
    pub workstream_id: String,
    pub awaiting_approval: bool,
}

pub async fn active_project_task_work(db: impl sqlx::PgExecutor<'_>, project_task_id: &str) -> sqlx::Result<Option<ActiveWork>> {
    let active = ACTIVE_WORKSTREAM_STATUSES.iter().map(|status| format!("'{status}'")).collect::<Vec<_>>().join(",");
    let row = sqlx::query(&format!(
        "select w.id,
                exists(select 1 from runs r where r.workstream_id = w.id and r.status = 'pending_approval') as awaiting_approval
           from workstreams w
          where w.project_task_id = $1 and w.archived = false
            and (w.status in ({active})
                 or exists(select 1 from runs r where r.workstream_id = w.id and r.status = 'pending_approval'))
          order by w.created_at desc
          limit 1"
    ))
    .bind(project_task_id)
    .fetch_optional(db)
    .await?;
    row.map(|row| Ok(ActiveWork { workstream_id: row.try_get("id")?, awaiting_approval: row.try_get::<Option<bool>, _>("awaiting_approval")? == Some(true) }))
        .transpose()
}

/// One connected computer's agent slots (`AgentSlots`, with its name).
pub struct Computer {
    pub name: String,
    pub max: i64,
    pub active: i64,
}

/// Why a new worker cannot start now (`agentCapacityRefusal`). With no
/// computer connected nothing is refused: the work queues until one connects.
pub fn agent_capacity_refusal(computers: &[Computer], queued: i64) -> Option<String> {
    if computers.is_empty() {
        return None;
    }
    let limit: i64 = computers.iter().map(|computer| computer.max).sum();
    let running: i64 = computers.iter().map(|computer| computer.active.min(computer.max)).sum();
    if running + queued < limit {
        return None;
    }
    let each = computers
        .iter()
        .map(|computer| format!("{} runs {} of {}", computer.name, computer.active.min(computer.max), computer.max))
        .collect::<Vec<_>>()
        .join(", ");
    let waiting = if queued > 0 { format!(" and {queued} more {} queued", if queued == 1 { "is" } else { "are" }) } else { String::new() };
    Some(format!(
        "Every agent slot is in use: {each} agents at once{waiting}. Harness accounts are not the limit. A slot frees up as soon as running work finishes; start this work then, or raise Agents at once in Settings → Computers."
    ))
}

/// Delegate may start a worker directly; Review and Board park it as an approval (`boardStartRequiresApproval`).
pub fn board_start_requires_approval(autonomy: &str) -> bool {
    autonomy != "delegate"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_fleet_refuses_a_start() {
        let computer = |name: &str, max, active| Computer { name: name.into(), max, active };
        assert_eq!(agent_capacity_refusal(&[], 9), None);
        assert_eq!(agent_capacity_refusal(&[computer("mac", 2, 1)], 0), None);
        assert_eq!(
            agent_capacity_refusal(&[computer("mac", 2, 3), computer("pc", 1, 0)], 1).unwrap(),
            "Every agent slot is in use: mac runs 2 of 2, pc runs 0 of 1 agents at once and 1 more is queued. Harness accounts are not the limit. A slot frees up as soon as running work finishes; start this work then, or raise Agents at once in Settings → Computers."
        );
        assert!(board_start_requires_approval("review"));
        assert!(!board_start_requires_approval("delegate"));
    }
}
