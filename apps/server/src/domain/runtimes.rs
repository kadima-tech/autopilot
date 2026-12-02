//! The worker computers (runtimes) the operator manages in Settings: the list,
//! and how many agents each runs at once. The live connections are the
//! TypeScript worker hub's; this server tells it about a decision through the
//! stream bridge (`autopilot_contracts::stream::runtime_control`).

use autopilot_contracts::computers::agents_per_computer;
use autopilot_contracts::runtime_identity::RuntimeApprovalState;
use autopilot_contracts::views::{RuntimeStatus, RuntimeView};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::runtime_capabilities::offered_capabilities;

fn view(row: &PgRow) -> sqlx::Result<RuntimeView> {
    let capabilities: Option<Value> = row.try_get("capabilities")?;
    let capabilities = capabilities.unwrap_or(Value::Null);
    let setting: Option<i32> = row.try_get("max_concurrent")?;
    let status: Option<String> = row.try_get("status")?;
    let approval: Option<String> = row.try_get("approval_state")?;
    let deployment = std::env::var("AUTOPILOT_MAX_CONCURRENT_RUNS").ok().map(Value::String);
    let stored = match &capabilities {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    Ok(RuntimeView {
        id: row.try_get("id")?,
        name: row.try_get::<Option<String>, _>("name")?.unwrap_or_default(),
        host: row.try_get("host")?,
        machine_id: row.try_get::<Option<String>, _>("machine_id")?.filter(|id| !id.is_empty()),
        os: row.try_get("os")?,
        arch: row.try_get("arch")?,
        status: if status.as_deref() == Some("online") { RuntimeStatus::Online } else { RuntimeStatus::Offline },
        last_seen: iso_opt(row.try_get("last_seen")?),
        created_at: iso(row.try_get("created_at")?),
        capabilities: offered_capabilities(&capabilities),
        active_runs: i64::from(row.try_get::<i32, _>("active_runs")?),
        max_concurrent: agents_per_computer(setting.map(Value::from).as_ref(), Some(&stored), deployment.as_ref()),
        max_concurrent_setting: setting.map(i64::from),
        public_key: row.try_get("public_key")?,
        fingerprint: row.try_get("fingerprint")?,
        approval_state: approval.as_deref().and_then(RuntimeApprovalState::parse).unwrap_or_default(),
        approved_by: row.try_get("approved_by")?,
        approved_at: iso_opt(row.try_get("approved_at")?),
        key_changed_at: iso_opt(row.try_get("key_changed_at")?),
        rejected_at: iso_opt(row.try_get("rejected_at")?),
        removed_at: iso_opt(row.try_get("removed_at")?),
    })
}

/// Every runtime, oldest first, with the runs it holds leases for now.
pub async fn list(db: &PgPool) -> sqlx::Result<Vec<RuntimeView>> {
    sqlx::query(
        "select rt.*, (select count(*)::int from leases l where l.runtime_id = rt.id and l.status = 'active') as active_runs
           from runtimes rt order by rt.created_at asc",
    )
    .fetch_all(db)
    .await?
    .iter()
    .map(view)
    .collect()
}

/// Set how many agents a computer runs at once; `None` returns it to its
/// worker's own setting or the default. `false` when there is no such runtime.
pub async fn set_limit(db: &mut sqlx::PgConnection, id: &str, limit: Option<i64>) -> sqlx::Result<bool> {
    let updated = sqlx::query("update runtimes set max_concurrent = $2 where id = $1").bind(id).bind(limit.map(|value| value as i32)).execute(db).await?;
    Ok(updated.rows_affected() > 0)
}
