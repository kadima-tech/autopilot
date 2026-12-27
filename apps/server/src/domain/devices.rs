use std::collections::HashMap;

use autopilot_contracts::devices::{DeviceFact, DeviceFactView, DeviceHostView, DeviceKind, DeviceReport, DeviceView, FactSource, HostDriver};
use autopilot_contracts::needs::{missing, parse_needs, DeviceMatch};
use autopilot_contracts::runtime_identity::RuntimeApprovalState;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{Connection as _, PgConnection, PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::{made_devices, phones};

pub fn host_id(device_id: &str) -> String {
    format!("host_{device_id}")
}

pub async fn record_report(db: &mut PgConnection, device_id: &str, report: &DeviceReport) -> sqlx::Result<()> {
    let host = host_id(device_id);
    let mut tx = db.begin().await?;
    let made: bool = sqlx::query_scalar("select exists (select 1 from made_devices where device_id = $1)").bind(device_id).fetch_one(&mut *tx).await?;
    if made {
        record_facts(&mut tx, device_id, &report.facts).await?;
        return tx.commit().await;
    }
    sqlx::query(
        "insert into hosts (id, name, machine_id, drivers, last_seen)
         select $2, name, machine_id, $3::jsonb, now() from runtimes where id = $1
         on conflict (id) do update set name = excluded.name, machine_id = excluded.machine_id, drivers = excluded.drivers, last_seen = excluded.last_seen",
    )
    .bind(device_id)
    .bind(&host)
    .bind(sqlx::types::Json(&report.drivers))
    .execute(&mut *tx)
    .await?;
    sqlx::query("update runtimes set host_id = $2, kind = $3 where id = $1").bind(device_id).bind(&host).bind(report.kind.as_str()).execute(&mut *tx).await?;
    if record_facts(&mut tx, device_id, &report.facts).await? {
        crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    }
    tx.commit().await
}

/// Replaces what was measured on a device, and says whether that changed anything.
pub async fn record_facts(db: &mut PgConnection, device_id: &str, facts: &[DeviceFact]) -> sqlx::Result<bool> {
    let keys: Vec<&str> = facts.iter().map(|fact| fact.key.as_str()).collect();
    let values: Vec<&str> = facts.iter().map(|fact| fact.value.as_str()).collect();
    let gone = sqlx::query("delete from device_facts where device_id = $1 and source = $2 and key <> all($3)")
        .bind(device_id)
        .bind(FactSource::Probed.as_str())
        .bind(&keys)
        .execute(&mut *db)
        .await?
        .rows_affected();
    let changed: i64 = sqlx::query_scalar(
        "with told as (select * from unnest($3::text[], $4::text[]) as t(key, value)),
              before as (select key, value from device_facts where device_id = $1 and source = $2),
              kept as (
                insert into device_facts (device_id, key, source, value, checked_at) select $1, key, $2, value, now() from told
                on conflict (device_id, key, source) do update set value = excluded.value, checked_at = excluded.checked_at)
         select count(*) from told left join before using (key) where before.value is distinct from told.value",
    )
    .bind(device_id)
    .bind(FactSource::Probed.as_str())
    .bind(&keys)
    .bind(&values)
    .fetch_one(&mut *db)
    .await?;
    Ok(gone > 0 || changed > 0)
}

/// The devices, and with needs such as `macos,xcode>=16` also how each one compares.
pub fn against(devices: &[DeviceView], needs: Option<&str>) -> Result<Value, String> {
    let Some(needs) = needs else { return Ok(json!({ "devices": devices })) };
    let needs = parse_needs([needs])?;
    let matches: Vec<DeviceMatch> = devices.iter().map(|device| DeviceMatch { device_id: device.id.clone(), missing: missing(&needs, device) }).collect();
    Ok(json!({ "devices": devices, "matches": matches }))
}

const FACTS: &str = "select distinct on (device_id, key) device_id, key, value, source, checked_at from device_facts
     where device_id = any($1)
     order by device_id, key, case source when 'probed' then 0 when 'declared' then 1 else 2 end";

pub async fn facts_of(db: &mut PgConnection, ids: &[String]) -> sqlx::Result<HashMap<String, Vec<DeviceFactView>>> {
    let mut facts: HashMap<String, Vec<DeviceFactView>> = HashMap::new();
    for row in sqlx::query(FACTS).bind(ids).fetch_all(&mut *db).await? {
        let source: String = row.try_get("source")?;
        let Some(source) = FactSource::from_wire(&source) else { continue };
        facts.entry(row.try_get("device_id")?).or_default().push(DeviceFactView {
            key: row.try_get("key")?,
            value: row.try_get("value")?,
            source,
            checked_at: iso(row.try_get("checked_at")?),
        });
    }
    Ok(facts)
}

fn host_view(row: &PgRow) -> sqlx::Result<Option<DeviceHostView>> {
    let Some(id) = row.try_get::<Option<String>, _>("host_id")? else { return Ok(None) };
    let drivers: Option<Value> = row.try_get("host_drivers")?;
    let drivers: Vec<HostDriver> = drivers.and_then(|drivers| serde_json::from_value(crate::db::stored_json(&drivers)).ok()).unwrap_or_default();
    Ok(Some(DeviceHostView { id, name: row.try_get::<Option<String>, _>("host_name")?.unwrap_or_default(), drivers }))
}

pub async fn list(db: &mut PgConnection) -> sqlx::Result<Vec<DeviceView>> {
    let rows = sqlx::query(
        "select rt.id, rt.name, rt.kind, rt.status, rt.last_seen, rt.approval_state, h.id as host_id, h.name as host_name, h.drivers as host_drivers,
                coalesce(m.makes, h.makes) as makes
           from runtimes rt left join hosts h on h.id = rt.host_id left join made_devices m on m.device_id = rt.id
          where rt.removed_at is null order by rt.created_at asc, rt.id asc",
    )
    .fetch_all(&mut *db)
    .await?;
    let ids = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<Vec<String>>>()?;
    let mut facts = facts_of(&mut *db, &ids).await?;
    let mut attached = phones::by_parent(&mut *db).await?;
    let mut made = made_devices::views(db).await?;
    rows.iter()
        .zip(&ids)
        .map(|(row, id)| {
            let kind: String = row.try_get("kind")?;
            let status: Option<String> = row.try_get("status")?;
            let approval: Option<String> = row.try_get("approval_state")?;
            let made = made.remove(id);
            let makes: Option<Value> = row.try_get("makes")?;
            Ok(DeviceView {
                id: id.clone(),
                name: row.try_get::<Option<String>, _>("name")?.unwrap_or_default(),
                kind: DeviceKind::from_wire(&kind).unwrap_or_default(),
                online: status.as_deref() == Some("online"),
                last_seen: iso_opt(row.try_get("last_seen")?),
                approval_state: approval.as_deref().and_then(RuntimeApprovalState::parse).unwrap_or_default(),
                host: host_view(row)?.map(|host| if made.is_some() { DeviceHostView { drivers: Vec::new(), ..host } } else { host }),
                facts: facts.remove(id).unwrap_or_default(),
                attached: attached.remove(id).unwrap_or_default(),
                makes: makes.and_then(|makes| serde_json::from_value(crate::db::stored_json(&makes)).ok()).unwrap_or_default(),
                made,
            })
        })
        .collect()
}

pub async fn approved(db: &mut PgConnection) -> sqlx::Result<Vec<DeviceView>> {
    Ok(list(db).await?.into_iter().filter(|device| device.approval_state.can_receive_leases()).collect())
}

/// The approved devices without those made for other work than that of the run that holds this token.
pub async fn open_to(db: &PgPool, token: Option<&str>) -> sqlx::Result<Vec<DeviceView>> {
    let own = made_devices::of_run(db, token).await?;
    let mut conn = db.acquire().await?;
    Ok(approved(&mut conn).await?.into_iter().filter(|device| device.made.is_none() || own.contains(&device.id)).collect())
}

pub enum Declared {
    Done,
    UnknownDevice,
    Measured(String),
}

async fn known(db: &mut PgConnection, device_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists (select 1 from runtimes where id = $1 and removed_at is null)").bind(device_id).fetch_one(db).await
}

pub async fn declare(db: &PgPool, device_id: &str, fact: &DeviceFact) -> sqlx::Result<Declared> {
    let mut tx = db.begin().await?;
    if !known(&mut tx, device_id).await? {
        return Ok(Declared::UnknownDevice);
    }
    let measured: Option<String> = sqlx::query_scalar("select value from device_facts where device_id = $1 and key = $2 and source = $3")
        .bind(device_id)
        .bind(&fact.key)
        .bind(FactSource::Probed.as_str())
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(value) = measured {
        return Ok(Declared::Measured(value));
    }
    sqlx::query(
        "insert into device_facts (device_id, key, source, value, checked_at) values ($1, $2, $3, $4, now())
         on conflict (device_id, key, source) do update set value = excluded.value, checked_at = excluded.checked_at",
    )
    .bind(device_id)
    .bind(&fact.key)
    .bind(FactSource::Declared.as_str())
    .bind(&fact.value)
    .execute(&mut *tx)
    .await?;
    crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    tx.commit().await?;
    Ok(Declared::Done)
}

pub async fn retract(db: &PgPool, device_id: &str, key: &str) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let removed = sqlx::query("delete from device_facts where device_id = $1 and key = $2 and source = $3")
        .bind(device_id)
        .bind(key)
        .bind(FactSource::Declared.as_str())
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0;
    if removed {
        crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    }
    tx.commit().await?;
    Ok(removed)
}
