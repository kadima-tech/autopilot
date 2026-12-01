//! Lookups on the project a request names.

use sqlx::PgPool;

/// Whether a project with this id exists.
pub async fn exists(db: &PgPool, id: &str) -> sqlx::Result<bool> {
    let found: Option<i32> = sqlx::query_scalar("select 1 from projects where id = $1").bind(id).fetch_optional(db).await?;
    Ok(found.is_some())
}
