//! The starts that ended runs still owe, because their work goes on in a next run.

use sqlx::{PgConnection, PgExecutor, PgPool};

/// Stored with the run's ending, so a crash after it does not lose the start.
pub async fn owe(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<()> {
    sqlx::query("update runs set start_owed = true where id = $1").bind(run_id).execute(tx).await?;
    Ok(())
}

/// False when the run owed no start any more.
pub async fn settle(db: impl PgExecutor<'_>, run_id: &str) -> sqlx::Result<bool> {
    let settled = sqlx::query("update runs set start_owed = false where id = $1 and start_owed").bind(run_id).execute(db).await?;
    Ok(settled.rows_affected() > 0)
}

/// Settles the starts that a new workstream, or a node's turn on the ticket, makes: those owed for its ticket and by the workstream it follows.
pub async fn settle_with(tx: &mut PgConnection, ticket_id: Option<&str>, predecessor: Option<&str>) -> sqlx::Result<()> {
    sqlx::query(
        "update runs r set start_owed = false from workstreams w
          where r.start_owed and w.id = r.workstream_id and (w.project_task_id = $1 or w.id = $2)",
    )
    .bind(ticket_id)
    .bind(predecessor)
    .execute(tx)
    .await?;
    Ok(())
}

/// The runs that still owe a start, with their workstreams.
pub async fn all(db: &PgPool) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("select id, workstream_id from runs where start_owed order by finished_at, id").fetch_all(db).await
}
