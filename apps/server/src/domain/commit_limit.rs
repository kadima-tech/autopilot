//! The per-run commit file limit, on the control plane's side: a run the
//! worker refused for its size opens an approval on its workstream, and an
//! approved one lets exactly one later run of that workstream commit past the
//! limit (the lease's `commitLimitOverride`). The refusal's wording and the
//! limit itself are `autopilot_contracts::commit_limit`; the worker enforces it.

use anyhow::Result;
use autopilot_contracts::commit_limit::{CommitLimitRefusal, COMMIT_LIMIT_ACTION};
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::workstream_lifecycle::{append, Row};

/// What the workstream is told when the user approves: the next run commits
/// what the refused run left, and the agent finishes from there.
pub const APPROVED_MESSAGE: &str = "I approved committing this change beyond the per-run file limit, for one run. \
The platform commits what the refused run left in the worktree when this run starts; check it is the change you meant, \
finish anything still missing, and leave generated directories (node_modules, target, caches) out of the change.";

fn text<'a>(row: &'a Row, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

/// A run that failed for its size opens the approval to commit it anyway.
/// Answers the approval's id, or `None` when `error` is no such refusal.
pub async fn open_approval(db: &PgPool, run: &Row, workstream_id: &str, error: &str) -> Result<Option<String>> {
    let Some(refusal) = CommitLimitRefusal::parse(error) else { return Ok(None) };
    let run_id = text(run, "id");
    let task_id = text(run, "task_id");
    let title: Option<String> = match task_id {
        Some(task_id) => sqlx::query_scalar("select title from tasks where id = $1").bind(task_id).fetch_optional(db).await?.flatten(),
        None => None,
    };
    let approval_id = new_id("apv");
    let scope = json!({
        "files": refusal.files,
        "limit": refusal.limit,
        "largest": refusal.largest.iter().map(|(dir, count)| json!({ "directory": dir, "files": count })).collect::<Vec<_>>(),
        // The kept commit's subject: the refused run's own work.
        "subject": js::truncate(title.as_deref().unwrap_or("Change approved over the file limit"), 120),
        "approveLabel": "Commit anyway",
        "declineLabel": "Keep refused",
    });
    sqlx::query("insert into approvals (id, workstream_id, task_id, run_id, action, scope, status) values ($1,$2,$3,$4,$5,$6::jsonb,'pending')")
        .bind(&approval_id)
        .bind(workstream_id)
        .bind(task_id)
        .bind(run_id)
        .bind(COMMIT_LIMIT_ACTION)
        .bind(&scope)
        .execute(db)
        .await?;
    let requested = json!({
        "approvalId": approval_id,
        "runId": run_id,
        "action": COMMIT_LIMIT_ACTION,
        "title": refusal.approval_title(),
        "detail": refusal.approval_detail(),
        "severity": "normal",
        "scope": scope,
    });
    append(db, workstream_id, &[("approval.requested", requested)], "system").await?;
    Ok(Some(approval_id))
}

/// The user's answer. Approving records it and continues the workstream, whose
/// next run claims the override; declining records it and changes nothing.
pub async fn resolve(reach: &Reach<'_>, approval: &Row, approved: bool, note: Option<&str>, actor_id: &str) -> Result<Result<(), String>> {
    let db = reach.db;
    let Some(approval_id) = text(approval, "id") else { return Ok(Err("Unknown approval".into())) };
    let Some(workstream_id) = text(approval, "workstream_id") else { return Ok(Err("Unknown workstream".into())) };
    let decision = if approved { "approved" } else { "denied" };
    sqlx::query("update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1")
        .bind(approval_id)
        .bind(decision)
        .bind(note)
        .bind(actor_id)
        .execute(db)
        .await?;
    let mut resolved = json!({ "approvalId": approval_id, "decision": decision });
    if let Some(note) = note.filter(|note| !note.is_empty()) {
        resolved["note"] = json!(note);
    }
    append(db, workstream_id, &[("approval.resolved", resolved)], actor_id).await?;
    if !approved {
        return Ok(Ok(()));
    }
    crate::domain::discovery_decisions::message_workstream(reach, workstream_id, APPROVED_MESSAGE, actor_id).await
}

/// An approved override for the workstream that no other run has used: this
/// run claims it, so one approval lets one run through. A lease granted again
/// for the same run keeps its claim. Answers the approval's id and the
/// subject the kept leftovers are committed under.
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

/// The run-history line a run that claimed an override starts with.
pub fn claimed_note(approval_id: &str) -> String {
    format!("This run may commit past the per-run file limit: the user approved it ({approval_id}). Generated directories new to the branch are still left out.")
}
