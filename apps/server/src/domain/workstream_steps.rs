//! Workstreams as a chain shaped like the workflow they follow.
//!
//! Every step of the work is a workstream: engineering (`work`), an
//! investigation, and each workflow node turn (`discovery`, `review`, `debt`)
//! in a workstream of its own, its *step workstream*. The turn still runs
//! exactly as before (`node_turns`); its step workstream is where it is listed,
//! opened, filtered and archived like any other work, and its `step.status`
//! events fold into the step's status (`projector`).
//!
//! `workstream_links` records each hand-off of control between them:
//! `next` forward along the workflow (Discovery → Engineering → Review),
//! `continue` when a step carries on in a new workstream (a fork), and
//! `return` when control goes back (a review sending the work back to
//! engineering). The workstream view reads both ends (`previous`, `next`).

use anyhow::Result;
use autopilot_contracts::stream::workstream_pointer;
use autopilot_contracts::views::{WorkstreamKind, WorkstreamLinkRelation};
use autopilot_contracts::workflow_events::container_capability;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::HashMap;

use crate::domain::ids::new_id;
use crate::domain::store::append_workstream;
use crate::stream::publish;

/// The actor a step's own events are recorded under.
const ACTOR: &str = "workflow";

/// Record that `from` handed control to `to`, once per relation, and tell
/// clients that both ends changed.
pub async fn link(tx: &mut PgConnection, from: &str, to: &str, relation: WorkstreamLinkRelation) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let inserted = sqlx::query(
        "insert into workstream_links (id, project_id, from_workstream_id, to_workstream_id, relation)
         select $1, w.project_id, $2, $3, $4 from workstreams w where w.id = $2
         on conflict (from_workstream_id, to_workstream_id, relation) do nothing",
    )
    .bind(new_id("wslink"))
    .bind(from)
    .bind(to)
    .bind(relation.as_str())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted > 0 {
        publish(tx, &workstream_pointer(from)).await?;
        publish(tx, &workstream_pointer(to)).await?;
    }
    Ok(())
}

/// The links touching `ids`, as each workstream's `(previous, next)` ends.
pub async fn links_of(db: &PgPool, ids: &[String]) -> sqlx::Result<HashMap<String, (Vec<Value>, Vec<Value>)>> {
    let mut ends: HashMap<String, (Vec<Value>, Vec<Value>)> = HashMap::new();
    if ids.is_empty() {
        return Ok(ends);
    }
    let rows = sqlx::query(
        "select from_workstream_id, to_workstream_id, relation from workstream_links
          where from_workstream_id = any($1) or to_workstream_id = any($1)
          order by created_at asc, id asc",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    for row in rows {
        let (from, to, relation): (String, String, String) = (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
        if ids.contains(&to) {
            ends.entry(to.clone()).or_default().0.push(json!({ "workstreamId": from, "relation": relation }));
        }
        if ids.contains(&from) {
            ends.entry(from).or_default().1.push(json!({ "workstreamId": to, "relation": relation }));
        }
    }
    Ok(ends)
}

/// What a step's status event says, in words.
fn status_message(kind: WorkstreamKind, status: &str, title: &str, detail: Option<&str>) -> String {
    let label = kind.label();
    let detail = detail.map(str::trim).filter(|text| !text.is_empty());
    match (status, detail) {
        ("queued", _) => format!("{label} queued: {title}"),
        ("running", _) => format!("{label} started"),
        ("completed", Some(summary)) => summary.to_string(),
        ("completed", None) => format!("{label} finished"),
        ("failed", Some(error)) => format!("{label} failed: {error}"),
        ("failed", None) => format!("{label} failed"),
        _ => format!("{label} cancelled"),
    }
}

/// Give a just-queued node turn its own step workstream, when its container's
/// capability is a workflow step, and link it into the chain. A failure here
/// never stops the turn: it is logged and the turn runs as it always has.
pub async fn open_step(db: &PgPool, turn_id: &str) {
    if let Err(err) = try_open_step(db, turn_id).await {
        eprintln!("[server] could not list node turn {turn_id} as a workstream: {err:#}");
    }
}

async fn try_open_step(db: &PgPool, turn_id: &str) -> Result<Option<String>> {
    let Some(row) = sqlx::query("select project_id, agent, workstream_id, project_task_id, title, objective from node_turns where id = $1")
        .bind(turn_id)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    let agent: String = row.try_get("agent")?;
    let Some(kind) = container_capability(&agent).as_deref().and_then(WorkstreamKind::from_capability) else { return Ok(None) };
    let project_id: String = row.try_get("project_id")?;
    let judged: Option<String> = row.try_get("workstream_id")?;
    let ticket: Option<String> = row.try_get("project_task_id")?;
    let title: String = row.try_get("title")?;
    let objective: String = row.try_get("objective")?;
    // A review or debt step reads the branch of the work it judges; discovery has none yet.
    let work: Option<(Option<String>, String, String)> = match &judged {
        Some(id) => sqlx::query_as("select repo_id, branch, base_branch from workstreams where id = $1").bind(id).fetch_optional(db).await?,
        None => None,
    };
    let (repo_id, branch, base_branch) = work.unwrap_or((None, String::new(), "main".into()));

    let id = new_id("ws");
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into workstreams (id, project_id, repo_id, title, objective, status, branch, base_branch, repo_ready, kind)
         values ($1,$2,$3,$4,$5,'queued',$6,$7,true,$8)",
    )
    .bind(&id)
    .bind(&project_id)
    .bind(&repo_id)
    .bind(&title)
    .bind(&objective)
    .bind(&branch)
    .bind(&base_branch)
    .bind(kind.as_str())
    .execute(&mut *tx)
    .await?;
    sqlx::query("update node_turns set step_workstream_id = $2 where id = $1").bind(turn_id).bind(&id).execute(&mut *tx).await?;
    let message = status_message(kind, "queued", &title, None);
    // From here on its agent events are kept on this workstream (`node_turns::on_event`).
    append_workstream(&mut tx, &id, &[("step.status", json!({ "turnId": turn_id, "status": "queued", "message": message, "recordsTurns": true }))], ACTOR).await?;
    if let Some(work) = &judged {
        link(&mut tx, work, &id, WorkstreamLinkRelation::Next).await?;
    } else if let Some(ticket) = &ticket {
        // Discovery run again on the same ticket carries the earlier one on.
        let earlier: Option<String> = sqlx::query_scalar(
            "select n.step_workstream_id from node_turns n join workstreams w on w.id = n.step_workstream_id
              where n.project_task_id = $1 and n.id <> $2 and w.kind = $3
              order by n.created_at desc, n.id desc limit 1",
        )
        .bind(ticket)
        .bind(turn_id)
        .bind(kind.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(earlier) = earlier {
            link(&mut tx, &earlier, &id, WorkstreamLinkRelation::Continue).await?;
        }
    }
    tx.commit().await?;
    Ok(Some(id))
}

/// The turn moved on (`running`, `completed`, `failed`, `cancelled`): its step
/// workstream says so. Nothing for a turn without one. Never fails the turn.
pub async fn step_moved(db: &PgPool, turn_id: &str, status: &str, detail: Option<&str>) {
    if let Err(err) = try_step_moved(db, turn_id, status, detail).await {
        eprintln!("[server] could not record node turn {turn_id} on its workstream: {err:#}");
    }
}

async fn try_step_moved(db: &PgPool, turn_id: &str, status: &str, detail: Option<&str>) -> Result<()> {
    let step: Option<(String, String, String)> = sqlx::query_as(
        "select w.id, w.kind, w.title from node_turns n join workstreams w on w.id = n.step_workstream_id where n.id = $1",
    )
    .bind(turn_id)
    .fetch_optional(db)
    .await?;
    let Some((id, kind, title)) = step else { return Ok(()) };
    let message = status_message(WorkstreamKind::from_stored(Some(&kind)), status, &title, detail);
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, &id, &[("step.status", json!({ "turnId": turn_id, "status": status, "message": message }))], ACTOR).await?;
    tx.commit().await?;
    Ok(())
}

/// An engineering workstream started on `ticket`: the ticket's latest
/// discovery step hands control to it, unless that discovery already handed
/// it to earlier engineering (a fork links itself as `continue`).
pub async fn link_engineering_start(tx: &mut PgConnection, ticket: &str, workstream_id: &str) -> Result<()> {
    let discovery: Option<String> = sqlx::query_scalar(
        "select w.id from node_turns n join workstreams w on w.id = n.step_workstream_id
          where n.project_task_id = $1 and w.kind = 'discovery'
            and not exists (select 1 from workstream_links l where l.from_workstream_id = w.id and l.relation = 'next')
          order by n.created_at desc, n.id desc limit 1",
    )
    .bind(ticket)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(discovery) = discovery {
        link(tx, &discovery, workstream_id, WorkstreamLinkRelation::Next).await?;
    }
    Ok(())
}

/// A review sent the work back to engineering: control returns from the
/// latest review step on `workstream_id` to it.
pub async fn link_review_return(db: &PgPool, workstream_id: &str) -> Result<()> {
    let review: Option<String> = sqlx::query_scalar(
        "select w.id from node_turns n join workstreams w on w.id = n.step_workstream_id
          where n.workstream_id = $1 and w.kind = 'review'
          order by n.created_at desc, n.id desc limit 1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    if let Some(review) = review {
        let mut tx = db.begin().await?;
        link(&mut tx, &review, workstream_id, WorkstreamLinkRelation::Return).await?;
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_says_where_it_stands_in_words() {
        assert_eq!(status_message(WorkstreamKind::Review, "queued", "Review #12", None), "Review queued: Review #12");
        assert_eq!(status_message(WorkstreamKind::Discovery, "running", "x", None), "Discovery started");
        assert_eq!(status_message(WorkstreamKind::Review, "completed", "x", Some(" Approved. ")), "Approved.");
        assert_eq!(status_message(WorkstreamKind::Debt, "completed", "x", None), "Tech debt finished");
        assert_eq!(status_message(WorkstreamKind::Review, "failed", "x", Some("lease ran out")), "Review failed: lease ran out");
        assert_eq!(status_message(WorkstreamKind::Discovery, "cancelled", "x", None), "Discovery cancelled");
    }
}
