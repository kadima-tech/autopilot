use sqlx::PgPool;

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
              (select l.runtime_id from leases l where l.run_id = s.run_id and l.created_at <= s.created_at order by l.epoch desc limit 1) = $3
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
