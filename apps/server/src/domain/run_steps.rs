//! The plan a run declares for itself: named steps, kept as `run.steps` events and folded into `runs.steps`.

use anyhow::Result;
use autopilot_contracts::domain::RunStatus;
use autopilot_contracts::js;
use autopilot_contracts::run_steps::{settled_plan, updated_plan, RunStep, RunStepsInput};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::agent_tools::{tool_run, Refusal, ToolAnswer};
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;
use crate::domain::workstream_lifecycle::runtime_name;

fn stored(steps: Option<&Value>) -> Vec<RunStep> {
    steps.map(stored_json).and_then(|steps| serde_json::from_value(steps).ok()).unwrap_or_default()
}

/// A run's plan as clients read it.
pub fn plan(steps: Option<&Value>, status: Option<&str>, finished_at: Option<&str>) -> Vec<RunStep> {
    let steps = stored(steps);
    match status.and_then(RunStatus::from_wire) {
        Some(status) => settled_plan(steps, status, finished_at),
        None => steps,
    }
}

/// Changes the plan of the run that holds the token, and answers with the whole of it.
pub async fn update(db: &PgPool, token: &str, input: &RunStepsInput) -> Result<ToolAnswer> {
    let run = match tool_run(db, token, "The run has already finished; its steps are final", None).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let computer = match &run.runtime_id {
        Some(runtime_id) => Some(runtime_name(db, runtime_id).await?),
        None => None,
    };
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &run.workstream_id).await?;
    let steps: Option<Value> = sqlx::query_scalar("select steps from runs where id = $1").bind(&run.run_id).fetch_one(&mut *tx).await?;
    let before = stored(steps.as_ref());
    let after = match updated_plan(&before, input, computer.as_deref(), &js::now_iso()) {
        Ok(after) => after,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    if after != before {
        append_workstream(&mut tx, &run.workstream_id, &[("run.steps", json!({ "runId": run.run_id, "steps": after }))], "worker").await?;
    }
    tx.commit().await?;
    Ok(Ok(json!({ "runId": run.run_id, "steps": after })))
}
