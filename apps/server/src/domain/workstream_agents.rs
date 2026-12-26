//! The agents that work on one thing together: every workstream that links reach from one of them.

use std::collections::HashMap;

use autopilot_contracts::domain::WorkstreamStatus;
use autopilot_contracts::views::{WorkstreamAgent, WorkstreamAgents, WorkstreamKind, WorkstreamLink};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::iso_opt;
use crate::domain::workstream_steps::links_of;
use crate::domain::{run_steps, step_messages};

const GROUP: &str = "with recursive grouped(id) as (
    select w.id from workstreams w where w.id = $1
     union
    select n.id from grouped g cross join lateral (
      select to_workstream_id as id from workstream_links where from_workstream_id = g.id
       union all
      select from_workstream_id from workstream_links where to_workstream_id = g.id) n
)";

/// The group of a workstream, oldest first. `None` when there is no such workstream.
pub async fn load(db: &PgPool, workstream_id: &str) -> anyhow::Result<Option<WorkstreamAgents>> {
    let rows = sqlx::query(&format!(
        "{GROUP}
         select w.id, w.kind, w.title, w.status, r.id as run_id, n.id as turn_id, coalesce(n.status, r.status) as state,
                coalesce(n.adapter, r.adapter) as adapter, coalesce(nullif(n.model, ''), r.model) as model,
                coalesce(n.runtime_id, r.runtime_id) as runtime_id, rt.name as computer,
                coalesce(n.started_at, r.started_at) as started_at, coalesce(n.finished_at, r.finished_at) as finished_at,
                planned.steps as plan_steps, planned.status as plan_status, planned.finished_at as plan_finished_at
           from grouped g join workstreams w on w.id = g.id
           left join lateral (select * from runs where workstream_id = w.id order by created_at desc limit 1) r on true
           left join lateral (select * from node_turns where step_workstream_id = w.id order by created_at desc, id desc limit 1) n on true
           left join lateral (select steps, status, finished_at from runs where workstream_id = w.id and steps is not null order by created_at desc limit 1) planned on true
           left join runtimes rt on rt.id = coalesce(n.runtime_id, r.runtime_id)
          order by w.created_at, w.id"
    ))
    .bind(workstream_id)
    .fetch_all(db)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let ids = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<Vec<String>>>()?;
    let mut links = links_of(db, &ids).await?;
    let agents = rows.iter().map(|row| agent(row, &mut links)).collect::<anyhow::Result<_>>()?;
    Ok(Some(WorkstreamAgents { workstream_id: workstream_id.to_string(), agents }))
}

fn agent(row: &PgRow, links: &mut HashMap<String, (Vec<Value>, Vec<Value>)>) -> anyhow::Result<WorkstreamAgent> {
    let text = |name: &str| row.try_get::<Option<String>, _>(name);
    let ends = |values: Vec<Value>| values.into_iter().map(serde_json::from_value).collect::<Result<Vec<WorkstreamLink>, _>>();
    let workstream_id: String = row.try_get("id")?;
    let (previous, next) = links.remove(&workstream_id).unwrap_or_default();
    let kind = WorkstreamKind::from_stored(text("kind")?.as_deref());
    let (turn_id, state) = (text("turn_id")?, text("state")?);
    let over = turn_id.is_some() && matches!(state.as_deref(), Some("completed" | "failed" | "cancelled"));
    let status: String = row.try_get("status")?;
    let plan_ended = iso_opt(row.try_get("plan_finished_at")?);
    Ok(WorkstreamAgent {
        kind,
        role: kind.label().to_string(),
        title: row.try_get("title")?,
        status: WorkstreamStatus::from_wire(&status).ok_or_else(|| anyhow::anyhow!("workstream {workstream_id} has the unknown status {status}"))?,
        run_id: text("run_id")?,
        state,
        adapter: text("adapter")?,
        model: text("model")?,
        runtime_id: text("runtime_id")?,
        computer: text("computer")?,
        started_at: iso_opt(row.try_get("started_at")?),
        finished_at: iso_opt(row.try_get("finished_at")?),
        previous: ends(previous)?,
        next: ends(next)?,
        steps: run_steps::plan(row.try_get::<Option<Value>, _>("plan_steps")?.as_ref(), text("plan_status")?.as_deref(), plan_ended.as_deref()),
        refuses_messages: over.then(|| step_messages::OVER.to_string()),
        turn_id,
        workstream_id,
    })
}

pub struct Recipient {
    pub workstream_id: String,
    pub kind: WorkstreamKind,
    pub title: String,
}

/// The agent of the workstream's group that `to` names by its workstream, one of its runs or its turn.
pub async fn recipient(db: &PgPool, workstream_id: &str, to: &str) -> sqlx::Result<Result<Recipient, String>> {
    let found: Option<(String, Option<String>, String)> = sqlx::query_as(&format!(
        "{GROUP}
         select w.id, w.kind, w.title from grouped g join workstreams w on w.id = g.id
          where w.id = $2 or exists (select 1 from runs r where r.workstream_id = w.id and r.id = $2)
             or exists (select 1 from node_turns n where n.step_workstream_id = w.id and n.id = $2)"
    ))
    .bind(workstream_id)
    .bind(to)
    .fetch_optional(db)
    .await?;
    Ok(match found {
        Some((workstream_id, kind, title)) => Ok(Recipient { workstream_id, kind: WorkstreamKind::from_stored(kind.as_deref()), title }),
        None => Err(format!("No agent of this work is {to}. Name one by its workstream, run or turn, as the workstream's agents list them.")),
    })
}
