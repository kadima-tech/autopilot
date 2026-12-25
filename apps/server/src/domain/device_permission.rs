//! A run asks before it uses a computer that is shared or in production: once per run and computer, whether it reaches it,
//! moves there or starts there.

use anyhow::Result;
use autopilot_contracts::devices::DeviceView;
use autopilot_contracts::reach::asks_first;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};

use crate::db::stored_json;
use crate::domain::access_grants::request_approval;
use crate::domain::agent_tools::run_without_lease;
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;

const ACTION: &str = "device_reach";

/// A computer that a run must ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskFirst {
    pub device_id: String,
    pub name: String,
    /// `shared` or `production`.
    pub kind: &'static str,
}

impl AskFirst {
    pub fn of(device: &DeviceView) -> Option<AskFirst> {
        asks_first(device).map(|kind| AskFirst { device_id: device.id.clone(), name: device.name.clone(), kind })
    }

    pub fn waiting(&self) -> String {
        format!("{} is marked {}, so the user is asked first.", self.name, self.kind)
    }
}

pub enum Answer {
    NotAsked,
    Waiting,
    Allowed,
    /// What to tell the run.
    Refused(String),
}

/// What the user answered for this run and computer, if anything.
pub async fn answer(db: impl sqlx::PgExecutor<'_>, run_id: &str, computer: &AskFirst) -> sqlx::Result<Answer> {
    let asked: Vec<(String, Value, Option<String>)> =
        sqlx::query_as("select status, scope, note from approvals where run_id = $1 and action = $2 and status <> 'withdrawn' order by requested_at desc").bind(run_id).bind(ACTION).fetch_all(db).await?;
    let latest = asked.into_iter().find(|(_, scope, _)| stored_json(scope)["deviceId"] == computer.device_id.as_str());
    Ok(match latest {
        None => Answer::NotAsked,
        Some((status, ..)) if status == "approved" => Answer::Allowed,
        Some((status, ..)) if status == "pending" => Answer::Waiting,
        Some((_, _, note)) => {
            let note = note.filter(|note| !note.trim().is_empty()).map(|note| format!(": {note}")).unwrap_or_default();
            Answer::Refused(format!("The user does not want this run to use {}{note}", computer.name))
        }
    })
}

/// Asks the user unless this run already did, and gives what is answered now. `to` says what the run wants there.
pub async fn ask(db: &PgPool, run_id: &str, computer: &AskFirst, to: &str) -> Result<Answer> {
    let run = match run_without_lease(db, run_id).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Answer::Refused(refusal.error)),
    };
    let mut tx = db.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('device_reach:' || $1, 0))").bind(run_id).execute(&mut *tx).await?;
    let known = answer(&mut *tx, run_id, computer).await?;
    if !matches!(known, Answer::NotAsked) {
        return Ok(known);
    }
    let detail = format!("The agent wants to {to} {}, which is marked {}. This counts for this run only.", computer.name, computer.kind);
    let scope = json!({ "deviceId": computer.device_id, "approveLabel": "Allow for this run", "declineLabel": "Don't allow", "alwaysAsk": true });
    request_approval(&mut tx, &run, ACTION, &format!("Use {}?", computer.name), &detail, scope).await?;
    tx.commit().await?;
    Ok(Answer::Waiting)
}

/// Takes back what a run asked and nobody answered, once it started without it or ended. It may ask again.
pub async fn withdraw(tx: &mut PgConnection, run_id: &str) -> Result<()> {
    let workstream_id: Option<String> = sqlx::query_scalar("select workstream_id from runs where id = $1").bind(run_id).fetch_optional(&mut *tx).await?;
    if let Some(workstream_id) = &workstream_id {
        lock_workstream(tx, workstream_id).await?;
    }
    let unanswered: Vec<(String, String)> = sqlx::query_as(
        "update approvals set status = 'withdrawn', resolved_at = now(), resolved_by = 'system'
          where run_id = $1 and action = $2 and status = 'pending' returning id, workstream_id",
    )
    .bind(run_id)
    .bind(ACTION)
    .fetch_all(&mut *tx)
    .await?;
    for (approval_id, workstream_id) in unanswered {
        let withdrawn = json!({ "approvalId": approval_id, "decision": "denied", "withdrawn": true });
        append_workstream(&mut *tx, &workstream_id, &[("approval.resolved", withdrawn)], "system").await?;
    }
    Ok(())
}
