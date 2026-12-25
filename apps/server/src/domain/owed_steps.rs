//! The steps that follow a run's ending, kept until each is done.

use anyhow::Result;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::domain::hosted_commands::Reach;
use crate::domain::review_handoffs::Moving;
use crate::domain::workstream_lifecycle::{auto_open_change, record_change_failure, row, text};
use crate::domain::retry;
use crate::plugins::discovery;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Opens the change request of a finished run that goes to no review agent, or updates it.
    OpenChange,
    /// Gives an investigation's findings to the discovery that waits for them.
    ContinueDiscovery,
}

/// How often discovery is continued before its ticket goes to a person.
const DISCOVERY_ATTEMPTS: i32 = 8;

impl Step {
    const ALL: [Step; 2] = [Step::OpenChange, Step::ContinueDiscovery];

    const fn as_str(self) -> &'static str {
        match self {
            Step::OpenChange => "open_change",
            Step::ContinueDiscovery => "continue_discovery",
        }
    }
}

async fn owe(tx: &mut PgConnection, run_id: &str, step: Step, detail: Value) -> sqlx::Result<()> {
    sqlx::query(
        "insert into owed_steps (run_id, step, workstream_id, detail) select id, $2, workstream_id, $3::jsonb from runs where id = $1
         on conflict (run_id, step) do nothing",
    )
    .bind(run_id)
    .bind(step.as_str())
    .bind(detail)
    .execute(tx)
    .await?;
    Ok(())
}

/// `had_change` says whether the run's change request was open before the run ended.
pub async fn owe_change(tx: &mut PgConnection, run_id: &str, changed: bool, had_change: bool) -> sqlx::Result<()> {
    owe(tx, run_id, Step::OpenChange, json!({ "changed": changed, "hadChange": had_change })).await
}

/// Owed only when a ticket's discovery waits for this investigation.
pub async fn owe_discovery(tx: &mut PgConnection, run_id: &str, workstream_id: &str) -> sqlx::Result<()> {
    let waits: bool = sqlx::query_scalar("select exists (select 1 from project_tasks where discovery->>'status' = 'discovering' and discovery->>'workstreamId' = $1)")
        .bind(workstream_id)
        .fetch_one(&mut *tx)
        .await?;
    if waits {
        owe(tx, run_id, Step::ContinueDiscovery, json!({})).await?;
    }
    Ok(())
}

pub async fn settle(db: impl PgExecutor<'_>, run_id: &str, step: Step) -> sqlx::Result<()> {
    sqlx::query("delete from owed_steps where run_id = $1 and step = $2").bind(run_id).bind(step.as_str()).execute(db).await?;
    Ok(())
}

/// A turn on the ticket is what its investigation owed.
pub async fn settle_discovery_of(tx: &mut PgConnection, ticket_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from owed_steps s using project_tasks t where t.id = $1 and s.step = $2 and s.workstream_id = t.discovery->>'workstreamId'")
        .bind(ticket_id)
        .bind(Step::ContinueDiscovery.as_str())
        .execute(tx)
        .await?;
    Ok(())
}

pub async fn owes_discovery(db: &PgPool, workstream_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists (select 1 from owed_steps where workstream_id = $1 and step = $2)").bind(workstream_id).bind(Step::ContinueDiscovery.as_str()).fetch_one(db).await
}

/// Takes the steps this run owes and are due. What fails is taken again later.
pub async fn take(reach: &Reach<'_>, run_id: &str) -> Result<()> {
    let db = reach.db;
    let due: Vec<(String, Value, i32)> =
        sqlx::query_as("select step, detail, attempts from owed_steps where run_id = $1 and next_at <= now() order by step").bind(run_id).fetch_all(db).await?;
    for (name, detail, attempts) in due {
        let Some(step) = Step::ALL.into_iter().find(|step| step.as_str() == name) else { continue };
        let Err(err) = perform(reach, run_id, step, &detail).await else { continue };
        eprintln!("[server] could not take the step {name} that run {run_id} owes: {err:#}");
        let failed = attempts + 1;
        if step == Step::ContinueDiscovery && failed >= DISCOVERY_ATTEMPTS {
            settle(db, run_id, step).await?;
            continue;
        }
        sqlx::query("update owed_steps set attempts = $3, next_at = now() + make_interval(secs => $4), error = $5 where run_id = $1 and step = $2")
            .bind(run_id)
            .bind(step.as_str())
            .bind(failed)
            .bind(retry::after(failed as u32).as_secs_f64())
            .bind(format!("{err:#}"))
            .execute(db)
            .await?;
    }
    Ok(())
}

async fn perform(reach: &Reach<'_>, run_id: &str, step: Step, detail: &Value) -> Result<()> {
    let db = reach.db;
    let Some(run) = row(db, "runs", run_id).await? else { return Ok(()) };
    let workstream_id = text(&run, "workstream_id");
    match step {
        Step::OpenChange => {
            let Some(ws) = row(db, "workstreams", &workstream_id).await? else { return Ok(()) };
            let said = |key: &str| detail[key] == Value::Bool(true);
            if let Err(err) = auto_open_change(reach, &run, &ws, said("changed"), said("hadChange")).await {
                record_change_failure(db, run_id, &workstream_id, &format!("{err:#}"), true).await?;
            }
        }
        Step::ContinueDiscovery => {
            discovery::investigation_ended(reach, &workstream_id, run_id, run.get("error").and_then(Value::as_str)).await?;
        }
    }
    Ok(settle(db, run_id, step).await?)
}

/// Takes the steps that a stopped server, or a failure, left.
pub async fn sweep(reach: &Reach<'_>) -> Result<()> {
    let due: Vec<(String, String)> = sqlx::query_as("select distinct run_id, workstream_id from owed_steps where next_at <= now()").fetch_all(reach.db).await?;
    for (run_id, workstream_id) in due {
        let Some(_held) = Moving::unless_held(&workstream_id) else { continue };
        crate::profile_scope::for_owner(reach.db, &workstream_id, Box::pin(take(reach, &run_id))).await??;
    }
    Ok(())
}
