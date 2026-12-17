use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::PgExecutor;

pub const HARNESS_DEFAULTS: &str = "harnessDefaults";
pub const HARNESS_FALLBACK_ORDER: &str = "harnessFallbackOrder";

pub const WORKSTREAM_PERMISSIONS: &str = "workstreamPermissions";

pub async fn all(db: impl PgExecutor<'_>, owner: &str) -> sqlx::Result<Vec<(String, Value)>> {
    sqlx::query_as("select key, value from profile_settings where owner_profile_id = $1").bind(owner).fetch_all(db).await
}

pub async fn row(db: impl PgExecutor<'_>, owner: &str, key: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select value, updated_at from profile_settings where owner_profile_id = $1 and key = $2")
        .bind(owner)
        .bind(key)
        .fetch_optional(db)
        .await
}

pub async fn put(db: impl PgExecutor<'_>, owner: &str, key: &str, value: &Value) -> sqlx::Result<()> {
    sqlx::query(
        "insert into profile_settings (owner_profile_id, key, value, updated_at) values ($1,$2,$3::jsonb,now())
         on conflict (owner_profile_id, key) do update set value = excluded.value, updated_at = now()",
    )
    .bind(owner)
    .bind(key)
    .bind(value)
    .execute(db)
    .await
    .map(drop)
}

pub async fn remove(db: impl PgExecutor<'_>, owner: &str, key: &str) -> sqlx::Result<()> {
    sqlx::query("delete from profile_settings where owner_profile_id = $1 and key = $2").bind(owner).bind(key).execute(db).await.map(drop)
}
