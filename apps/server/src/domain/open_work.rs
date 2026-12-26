use autopilot_contracts::computers::{OpenWorkView, WorkMoveView};
use sqlx::{PgPool, Row};

use crate::db::iso;
use crate::domain::placement;

/// Every workstream run of the owner's projects that has not ended, oldest first.
pub async fn list(db: &PgPool, owner: &str) -> sqlx::Result<Vec<OpenWorkView>> {
    let rows = sqlx::query(
        "select r.id, r.workstream_id, r.adapter, r.status in ('queued','recovering') as waits, w.project_id, w.title,
                m.to_runtime_id, m.from_runtime_id, nullif(m.why, '') as why, coalesce(nullif(f.name, ''), m.from_runtime_id) as from_name, m.committed_at
           from runs r
           join workstreams w on w.id = r.workstream_id
           join projects p on p.id = w.project_id
           left join lateral (select to_runtime_id, from_runtime_id, why, committed_at from env_switches
                               where run_id = r.id and status = 'committed' and rescue_token is null order by committed_at desc limit 1) m on true
           left join runtimes f on f.id = m.from_runtime_id
          where r.status in ('queued','leased','running','recovering') and not w.archived and p.owner_profile_id = $1
          order by r.created_at, r.id",
    )
    .bind(owner)
    .fetch_all(db)
    .await?;
    let mut work = Vec::with_capacity(rows.len());
    for row in rows {
        let run_id: String = row.try_get("id")?;
        let waits: bool = row.try_get("waits")?;
        let placement = placement::latest(db, &run_id).await?;
        let on = placement.as_ref().and_then(|placement| placement.device_id.clone());
        let moved = match (on, row.try_get::<Option<String>, _>("to_runtime_id")?, row.try_get("committed_at")?) {
            (Some(on), Some(to), Some(at)) if on == to && !waits => {
                Some(WorkMoveView { from_device_id: row.try_get("from_runtime_id")?, from_device_name: row.try_get("from_name")?, why: row.try_get("why")?, at: iso(at) })
            }
            _ => None,
        };
        work.push(OpenWorkView {
            run_id,
            workstream_id: row.try_get("workstream_id")?,
            project_id: row.try_get("project_id")?,
            title: row.try_get("title")?,
            harness_id: row.try_get("adapter")?,
            waits,
            placement,
            moved,
        });
    }
    Ok(work)
}
