//! The agents that work on one thing together: every workstream that links reach from one of them.

use std::collections::HashMap;

use autopilot_contracts::domain::WorkstreamStatus;
use autopilot_contracts::evidence::LiveWork;
use autopilot_contracts::views::{WorkstreamAgent, WorkstreamAgents, WorkstreamKind, WorkstreamLink};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::iso_opt;
use crate::domain::open_work::{moved_to, LAST_MOVE, MOVE_COLUMNS};
use crate::domain::views::parse_ci_observation;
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
    let grouped: Vec<String> = sqlx::query_scalar(&format!("{GROUP} select w.id from grouped g join workstreams w on w.id = g.id")).bind(workstream_id).fetch_all(db).await?;
    if grouped.is_empty() {
        return Ok(None);
    }
    let agents = agents(db, &grouped).await?.into_iter().map(|work| work.agent).collect();
    Ok(Some(WorkstreamAgents { workstream_id: workstream_id.to_string(), agents }))
}

/// How each of these workstreams stands now, by its id. One that is gone is left out.
pub async fn live_work(db: &PgPool, ids: &[String]) -> anyhow::Result<HashMap<String, LiveWork>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(agents(db, ids).await?.into_iter().map(|work| (work.agent.workstream_id.clone(), work)).collect())
}

/// The agent of each of these workstreams, oldest first.
async fn agents(db: &PgPool, ids: &[String]) -> anyhow::Result<Vec<LiveWork>> {
    let rows = sqlx::query(&format!(
        "select w.id, w.kind, w.title, w.status, w.ci_status, r.id as run_id, n.id as turn_id, coalesce(n.status, r.status) as state,
                coalesce(n.adapter, r.adapter) as adapter, coalesce(nullif(n.model, ''), r.model) as model,
                coalesce(n.runtime_id, r.runtime_id) as runtime_id, rt.name as computer,
                coalesce(n.started_at, r.started_at) as started_at, coalesce(n.finished_at, r.finished_at) as finished_at,
                case when n.id is null then r.waiting else n.waiting end as waiting, {MOVE_COLUMNS},
                exists (select 1 from attention_items a where a.workstream_id = w.id) as needs_action,
                planned.steps as plan_steps, planned.status as plan_status, planned.finished_at as plan_finished_at
           from workstreams w
           left join lateral (select * from runs where workstream_id = w.id order by created_at desc limit 1) r on true
           left join lateral (select * from node_turns where step_workstream_id = w.id order by created_at desc, id desc limit 1) n on true
           left join lateral (select steps, status, finished_at from runs where workstream_id = w.id and steps is not null order by created_at desc limit 1) planned on true
           left join runtimes rt on rt.id = coalesce(n.runtime_id, r.runtime_id)
           {LAST_MOVE}
          where w.id = any($1)
          order by w.created_at, w.id"
    ))
    .bind(ids)
    .fetch_all(db)
    .await?;
    let mut links = links_of(db, ids).await?;
    rows.iter().map(|row| Ok(LiveWork { agent: agent(row, &mut links)?, ci: parse_ci_observation(row.try_get("ci_status")?), needs_action: row.try_get("needs_action")? })).collect()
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
    let waits = matches!(state.as_deref(), Some("queued" | "recovering"));
    let runtime_id = text("runtime_id")?;
    let moved = if waits { None } else { moved_to(row, runtime_id.as_deref())? };
    Ok(WorkstreamAgent {
        kind,
        role: kind.label().to_string(),
        title: row.try_get("title")?,
        status: WorkstreamStatus::from_wire(&status).ok_or_else(|| anyhow::anyhow!("workstream {workstream_id} has the unknown status {status}"))?,
        run_id: text("run_id")?,
        state,
        adapter: text("adapter")?,
        model: text("model")?,
        runtime_id,
        computer: text("computer")?,
        started_at: iso_opt(row.try_get("started_at")?),
        finished_at: iso_opt(row.try_get("finished_at")?),
        previous: ends(previous)?,
        next: ends(next)?,
        steps: run_steps::plan(row.try_get::<Option<Value>, _>("plan_steps")?.as_ref(), text("plan_status")?.as_deref(), plan_ended.as_deref()),
        refuses_messages: over.then(|| step_messages::OVER.to_string()),
        waiting: text("waiting")?.filter(|waiting| waits && !waiting.is_empty()),
        moved,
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
