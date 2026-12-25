use anyhow::Result;
use autopilot_contracts::commit_limit::{CommitLimitRefusal, COMMIT_LIMIT_ACTION};
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};

use crate::domain::approvals;
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::tool_approvals::Conversation;
use crate::domain::workstream_lifecycle::Row;

pub const APPROVED_MESSAGE: &str = "I approved committing this change beyond the per-run file limit, for one run. \
The platform commits what the refused run left in the worktree when this run starts; check it is the change you meant, \
finish anything still missing, and leave generated directories (node_modules, target, caches) out of the change.";

fn text<'a>(row: &'a Row, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

/// Asks a person whether the refused run may commit anyway, in the transaction that ends it.
pub async fn open_approval(tx: &mut PgConnection, run: &Row, workstream_id: &str, error: &str) -> Result<()> {
    let Some(refusal) = CommitLimitRefusal::parse(error) else { return Ok(()) };
    let run_id = text(run, "id");
    let task_id = text(run, "task_id");
    let title: Option<String> = match task_id {
        Some(task_id) => sqlx::query_scalar("select title from tasks where id = $1").bind(task_id).fetch_optional(&mut *tx).await?.flatten(),
        None => None,
    };
    let approval_id = new_id("apv");
    let scope = json!({
        "files": refusal.files,
        "limit": refusal.limit,
        "largest": refusal.largest.iter().map(|(dir, count)| json!({ "directory": dir, "files": count })).collect::<Vec<_>>(),
        "subject": js::truncate(title.as_deref().unwrap_or("Change approved over the file limit"), 120),
        "approveLabel": "Commit anyway",
        "declineLabel": "Keep refused",
    });
    let (approval_title, detail) = (refusal.approval_title(), refusal.approval_detail());
    let request = approvals::Request { workstream_id, task_id, run_id, action: COMMIT_LIMIT_ACTION, title: &approval_title, detail: &detail, severity: "normal", scope };
    approvals::request(tx, &approval_id, &request, "system").await
}

pub async fn resolve(reach: &Reach<'_>, approval: &Row, approved: bool, note: Option<&str>, actor_id: &str) -> Result<Result<(), String>> {
    let db = reach.db;
    let Some(approval_id) = text(approval, "id") else { return Ok(Err("Unknown approval".into())) };
    let Some(workstream_id) = text(approval, "workstream_id") else { return Ok(Err("Unknown workstream".into())) };
    let answer = approvals::Answer { approval_id, run_id: text(approval, "run_id"), approved, note, details: Vec::new(), actor_id };
    let mut tx = db.begin().await?;
    approvals::answer(&mut tx, Some(&Conversation::Workstream(workstream_id.into())), answer, Vec::new()).await?;
    tx.commit().await?;
    if !approved {
        return Ok(Ok(()));
    }
    crate::domain::discovery_decisions::message_workstream(reach, workstream_id, APPROVED_MESSAGE, actor_id).await
}

pub async fn claim_override(db: &PgPool, workstream_id: &str, run_id: &str) -> sqlx::Result<Option<(String, String)>> {
    let claimed: Option<(String, Value)> = sqlx::query_as(
        "update approvals set scope = coalesce(scope, '{}'::jsonb) || jsonb_build_object('claimedByRunId', $2::text)
          where id = (select id from approvals
                       where workstream_id = $1 and action = $3 and status = 'approved'
                         and (scope->>'claimedByRunId' is null or scope->>'claimedByRunId' = $2)
                       order by resolved_at desc limit 1)
          returning id, scope",
    )
    .bind(workstream_id)
    .bind(run_id)
    .bind(COMMIT_LIMIT_ACTION)
    .fetch_optional(db)
    .await?;
    Ok(claimed.map(|(id, scope)| {
        let subject = crate::db::stored_json(&scope).get("subject").and_then(Value::as_str).unwrap_or("Change approved over the file limit").to_owned();
        (id, subject)
    }))
}

pub fn claimed_note(approval_id: &str) -> String {
    format!("This run may commit past the per-run file limit: the user approved it ({approval_id}). Generated directories new to the branch are still left out.")
}
