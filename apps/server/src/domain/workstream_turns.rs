//! A workstream run's events and completion. Port of
//! `WorkstreamTurnSource.onEvent` and of `onComplete` up to
//! `CommandService.completeRun`
//! (`apps/api/src/domain/chat/sources/workstream.ts`).
//!
//! Events are appended here (`store::append_workstream`) with the turn
//! source's bookkeeping: the run's fetched base, the project MCP report, the
//! checkpoint fold and the harness session row. A completion is fenced here
//! (the lease ends before the pushed ref is read) and the pushed commit is
//! fast-forwarded into the workstream's home; `run_completion.rs` finishes
//! it. See "A workstream run's lifecycle with the plugin host" in
//! `docs/server.md`.

use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use autopilot_contracts::stream::StreamHintKind;
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::ids::new_id;
use crate::domain::lease_fence::{note_resumed, Lease};
use crate::domain::project_mcps::{mcp_reports_from, record_project_mcp_report};
use crate::domain::repo_manager::{delete_ref, home_path, merge_fast_forward, mirror_path, rev_parse};
use crate::domain::run_checkpoint::observe_checkpoint_event;
use crate::domain::store::append_workstream;
use crate::stream::publish_hint;

static BASE_SHA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{40,64}$").expect("static pattern"));

/// `onEvent` after the fence: the worker's event, stored with its bookkeeping.
pub async fn on_event(db: &PgPool, lease: &Lease, message: &Value) -> Result<()> {
    note_resumed(db, lease).await?;
    let reported = message.get("event").cloned().unwrap_or(Value::Null);
    let kind = reported.get("type").and_then(Value::as_str).unwrap_or_default().to_string();
    let reported_payload = reported.get("payload").cloned().unwrap_or(Value::Null);
    let mut payload = Map::new();
    payload.insert("runId".into(), json!(lease.run_id));
    if let Value::Object(fields) = &reported_payload {
        payload.extend(fields.clone());
    }
    let payload = Value::Object(payload);
    autopilot_contracts::events::parse_event(&kind, Some(&payload)).map_err(|err| anyhow::anyhow!("{err}"))?;
    if kind == "run.started" {
        // The exact base the worker fetched, not the head it expected to start from.
        let base_sha = reported_payload.get("baseSha").and_then(Value::as_str).map(str::trim).unwrap_or_default();
        if BASE_SHA.is_match(base_sha) {
            sqlx::query("update runs set base_sha = $2 where id = $1 and status in ('leased','running')")
                .bind(&lease.run_id)
                .bind(base_sha)
                .execute(db)
                .await?;
        }
    }
    if kind == "run.progress" {
        if let Some(reports) = mcp_reports_from(&reported_payload) {
            let project: Option<Option<String>> =
                sqlx::query_scalar("select project_id from workstreams where id = $1").bind(&lease.workstream_id).fetch_optional(db).await?;
            if let Some(project_id) = project.flatten().filter(|id| !id.is_empty()) {
                if record_project_mcp_report(db, &project_id, &reports).await? {
                    publish_hint(&mut *db.acquire().await?, StreamHintKind::Projects).await?;
                }
            }
        }
    }
    let mut tx = db.begin().await?;
    if kind == "agent.message" {
        if let Some(seq) = open_message_seq(&mut tx, &lease.workstream_id, &lease.run_id, &payload).await? {
            crate::domain::store::revise_workstream_event(&mut tx, seq, &kind, &payload).await?;
            tx.commit().await?;
            let mut conn = db.acquire().await?;
            observe_checkpoint_event(&mut conn, &lease.run_id, &kind, &payload, Some(seq)).await?;
            return Ok(());
        }
    }
    let seqs = append_workstream(&mut tx, &lease.workstream_id, &[(kind.as_str(), payload.clone())], "worker").await?;
    tx.commit().await?;
    let mut conn = db.acquire().await?;
    observe_checkpoint_event(&mut conn, &lease.run_id, &kind, &payload, seqs.first().copied()).await?;
    if kind == "session.started" {
        // Harness state the next run on this workstream needs before it starts.
        let session_id = match reported_payload.get("sessionId") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(other) => autopilot_contracts::js::to_string(Some(other)).unwrap_or_default(),
        };
        let resumable = reported_payload.get("resumable") != Some(&Value::Bool(false));
        sqlx::query("insert into sessions (id, run_id, workstream_id, harness_session_id, resumable) values ($1,$2,$3,$4,$5)")
            .bind(new_id("sess"))
            .bind(&lease.run_id)
            .bind(&lease.workstream_id)
            .bind(session_id)
            .bind(resumable)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

pub(crate) fn extends_open_message(previous: &Value, next_text: &str) -> bool {
    let Some(previous) = previous.as_object() else { return false };
    if previous.get("partial") != Some(&Value::Bool(true)) {
        return false;
    }
    let Some(old) = previous.get("text").and_then(Value::as_str).filter(|text| !text.is_empty()) else {
        return false;
    };
    next_text.starts_with(old)
}

async fn open_message_seq(tx: &mut PgConnection, workstream_id: &str, run_id: &str, next: &Value) -> Result<Option<i64>> {
    let next_text = next.get("text").and_then(Value::as_str).unwrap_or("");
    let Some(row) = sqlx::query(
        "select seq, payload from events
          where workstream_id = $1 and run_id = $2 and type = 'agent.message'
          order by seq desc limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let payload: Value = row.try_get("payload")?;
    if extends_open_message(&payload, next_text) { Ok(Some(row.try_get("seq")?)) } else { Ok(None) }
}

/// `integratePushed`: move the workstream branch to what a git transport
/// worker pushed, before the completion reads it. Why the work was not taken, if it was not.
pub async fn integrate_pushed(data_dir: &Path, lease: &Lease, git: &Value, head_sha: Option<&str>) -> Option<String> {
    let repo_id = git.get("repoId").and_then(Value::as_str).unwrap_or_default();
    let push_ref = git.get("pushRef").and_then(Value::as_str).unwrap_or_default();
    let branch = git.get("branch").and_then(Value::as_str).unwrap_or_default();
    let mirror = mirror_path(data_dir, repo_id);
    let outcome = async {
        let reported = head_sha.map(str::trim).filter(|sha| !sha.is_empty());
        let reported = reported.filter(|sha| Some(*sha) != git.get("headSha").and_then(Value::as_str))?;
        let pushed = rev_parse(&mirror, push_ref).await.ok();
        if pushed.as_deref() != Some(reported) {
            let shown = pushed.as_deref().map_or_else(|| "nothing".to_string(), short);
            return Some(format!(
                "The worker reported commit {}, but {push_ref} is at {shown}; the run's work was not integrated.",
                short(reported)
            ));
        }
        match merge_fast_forward(&home_path(data_dir, &lease.workstream_id), reported).await {
            Ok(_) => None,
            Err(err) => Some(format!("Could not integrate the pushed commit into {branch}: {err}")),
        }
    }
    .await;
    delete_ref(&mirror, push_ref).await;
    outcome
}

fn short(sha: &str) -> String {
    sha.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_growing_partial_extends_one_message_and_a_closed_one_does_not() {
        let open = json!({ "text": "Hello ", "partial": true });
        assert!(extends_open_message(&open, "Hello world"));
        assert!(extends_open_message(&open, "Hello "));
        assert!(!extends_open_message(&open, "Goodbye"));
        assert!(!extends_open_message(&json!({ "text": "Hello ", "partial": false }), "Hello world"));
        assert!(!extends_open_message(&json!({ "text": "Hello " }), "Hello world"));
        assert!(!extends_open_message(&json!({ "text": "", "partial": true }), "Hello"));
    }
}
