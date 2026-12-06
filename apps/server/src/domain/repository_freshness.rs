//! How fresh what Autopilot knows about a workstream's repository is: every
//! read of its forge state, answered or not. Port of `recordRepositoryReading`
//! (`apps/plugin-host/src/domain/repository-freshness.ts`); the readers stay
//! TypeScript with the PM context and the views that show it.

use autopilot_contracts::js;
use sqlx::PgPool;

/// `change_request` or `ci`.
pub async fn record_repository_reading(db: &PgPool, workstream_id: &str, kind: &str, error: Option<&str>) -> sqlx::Result<()> {
    let at = crate::db::iso(chrono::Utc::now());
    sqlx::query(
        "insert into repository_readings (workstream_id, kind, attempted_at, checked_at, error)
           select $1, $2, $3::timestamptz, case when $4::text is null then $3::timestamptz end, $4::text
            where exists (select 1 from workstreams where id = $1)
         on conflict (workstream_id, kind) do update set
           attempted_at = excluded.attempted_at,
           checked_at = coalesce(excluded.checked_at, repository_readings.checked_at),
           error = excluded.error",
    )
    .bind(workstream_id)
    .bind(kind)
    .bind(at)
    .bind(error.filter(|error| !error.is_empty()).map(|error| js::truncate(error, 1000)))
    .execute(db)
    .await?;
    Ok(())
}
