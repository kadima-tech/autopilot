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
    let stored = crate::db::stored_json(&capabilities);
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
        made_by: row.try_get("made_by")?,
    })
}

/// Leaves out of `runtimes rt` what Autopilot made for one workstream.
pub const OWN: &str = "not exists (select 1 from made_devices m where m.device_id = rt.id)";

/// The key a computer opens what is sealed to it with.
pub async fn public_key(db: &PgPool, runtime_id: &str) -> sqlx::Result<Option<String>> {
    let key: Option<Option<String>> = sqlx::query_scalar("select public_key from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?;
    Ok(key.flatten().filter(|key| !key.is_empty()))
}

pub async fn list(db: &PgPool) -> anyhow::Result<Vec<RuntimeView>> {
    crate::plugins::refresh_harness_registry(db).await?;
    let rows = sqlx::query(
        "select rt.*, m.made_by, (select count(*)::int from leases l where l.runtime_id = rt.id and l.status = 'active') as active_runs
           from runtimes rt left join made_devices m on m.device_id = rt.id
          where m.gone_at is null or m.gone_at > now() - interval '7 days' order by rt.created_at asc",
    )
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(view).collect::<sqlx::Result<_>>()?)
}

pub async fn set_limit(db: &mut sqlx::PgConnection, id: &str, limit: Option<i64>) -> sqlx::Result<bool> {
    let updated = sqlx::query("update runtimes set max_concurrent = $2 where id = $1").bind(id).bind(limit.map(|value| value as i32)).execute(db).await?;
    Ok(updated.rows_affected() > 0)
}
