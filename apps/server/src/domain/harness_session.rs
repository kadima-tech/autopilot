//! The harness session a workstream turn continues. Port of `resumeSessionId`
//! in `apps/plugin-host/src/domain/chat/harness-session.ts`.

use sqlx::PgPool;

/// A session is resumed when it belongs to the same workstream and adapter and
/// this runtime is the computer that recorded it.
pub async fn resume_session_id(db: &PgPool, workstream_id: &str, adapter: &str, runtime_id: &str) -> sqlx::Result<Option<String>> {
    let session: Option<Option<String>> = sqlx::query_scalar(
        "select s.harness_session_id as session_id
           from sessions s
           left join runs r on r.id = s.run_id
           left join node_turns n on n.id = s.node_turn_id
          where s.resumable = true
            and coalesce(s.workstream_id, r.workstream_id, n.workstream_id) = $1
            and coalesce(r.adapter, n.adapter) = $2
            and (
              exists (select 1 from leases l where l.run_id = s.run_id and l.runtime_id = $3)
              or n.runtime_id = $3
            )
          order by s.created_at desc
          limit 1",
    )
    .bind(workstream_id)
    .bind(adapter)
    .bind(runtime_id)
    .fetch_optional(db)
    .await?;
    Ok(session.flatten().map(|id| id.trim().to_string()).filter(|id| !id.is_empty()))
}
