//! Settings that belong to one profile, not the install (`profile_settings`):
//! the harness and model defaults, the harness fallback order, and
//! account-scope configuration values. Two profiles on one runner each keep
//! their own; the install's own preferences (auto-update, the Jev key, the
//! user's computer) stay in `app_settings`.

use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::PgExecutor;

/// The harness and model defaults every project inherits.
pub const HARNESS_DEFAULTS: &str = "harnessDefaults";
/// The order harnesses are tried in when a project's is unavailable.
pub const HARNESS_FALLBACK_ORDER: &str = "harnessFallbackOrder";

/// What each workstream type may read and write.
pub const WORKSTREAM_PERMISSIONS: &str = "workstreamPermissions";

/// Every setting of `owner`, as `(key, value)`.
pub async fn all(db: impl PgExecutor<'_>, owner: &str) -> sqlx::Result<Vec<(String, Value)>> {
    sqlx::query_as("select key, value from profile_settings where owner_profile_id = $1").bind(owner).fetch_all(db).await
}

/// One setting of `owner`, with its `value` and `updated_at` columns.
pub async fn row(db: impl PgExecutor<'_>, owner: &str, key: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select value, updated_at from profile_settings where owner_profile_id = $1 and key = $2")
        .bind(owner)
        .bind(key)
        .fetch_optional(db)
        .await
}

/// Set one setting of `owner`.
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

/// Remove one setting of `owner`.
pub async fn remove(db: impl PgExecutor<'_>, owner: &str, key: &str) -> sqlx::Result<()> {
    sqlx::query("delete from profile_settings where owner_profile_id = $1 and key = $2").bind(owner).bind(key).execute(db).await.map(drop)
}
