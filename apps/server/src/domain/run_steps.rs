//! The plan a run declares for itself: named steps, kept as `run.steps` events and folded into `runs.steps`.

use anyhow::Result;
use autopilot_contracts::domain::RunStatus;
use autopilot_contracts::js;
use autopilot_contracts::run_steps::{settled_plan, updated_plan, RunStep, RunStepsInput};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::agent_tools::{tool_run, Refusal, ToolAnswer};
use crate::domain::node_turns::{NodeTurn, NO_WORKSTREAM};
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

/// Joins `planned`, the newest plan that a run or a turn of the workstream `w` declared.
pub const PLANNED: &str = "left join lateral (
      select steps, status, finished_at from (
        select steps, status, finished_at, created_at from runs where workstream_id = w.id and steps is not null
         union all
        select steps, status, finished_at, created_at from node_turns where step_workstream_id = w.id and steps is not null) plans
       order by created_at desc limit 1
    ) planned on true";

const FINISHED: &str = "The run has already finished; its steps are final";

struct Planner<'a> {
    table: &'static str,
    id: &'a str,
    workstream_id: &'a str,
    runtime_id: Option<&'a str>,
}

/// Changes the plan of the run that holds the token, and answers with the whole of it.
pub async fn update(db: &PgPool, token: &str, input: &RunStepsInput) -> Result<ToolAnswer> {
    let run = match tool_run(db, token, FINISHED, None).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    change(db, &Planner { table: "runs", id: &run.run_id, workstream_id: &run.workstream_id, runtime_id: run.runtime_id.as_deref() }, input).await
}

/// The same for a review or discovery turn, which shows its plan on its own workstream.
pub async fn update_of_turn(db: &PgPool, turn: &NodeTurn, input: &RunStepsInput) -> Result<ToolAnswer> {
    let Some(step) = &turn.step_workstream_id else { return Ok(Err(Refusal::new(NO_WORKSTREAM))) };
    change(db, &Planner { table: "node_turns", id: &turn.id, workstream_id: step, runtime_id: turn.runtime_id.as_deref() }, input).await
}

async fn change(db: &PgPool, planner: &Planner<'_>, input: &RunStepsInput) -> Result<ToolAnswer> {
    let Planner { table, id, workstream_id, runtime_id } = *planner;
    let computer = match runtime_id {
        Some(runtime_id) => Some(runtime_name(db, runtime_id).await?),
        None => None,
    };
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, workstream_id).await?;
    let steps: Option<Option<Value>> =
        sqlx::query_scalar(&format!("select steps from {table} where id = $1 and status in ('leased','running')")).bind(id).fetch_optional(&mut *tx).await?;
    let Some(steps) = steps else { return Ok(Err(Refusal::new(FINISHED))) };
    let before = stored(steps.as_ref());
    let after = match updated_plan(&before, input, computer.as_deref(), &js::now_iso()) {
        Ok(after) => after,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    if after != before {
        append_workstream(&mut tx, workstream_id, &[("run.steps", json!({ "runId": id, "steps": after }))], "worker").await?;
    }
    tx.commit().await?;
    Ok(Ok(json!({ "runId": id, "steps": after })))
}
