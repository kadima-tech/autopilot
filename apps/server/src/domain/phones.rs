use std::collections::HashMap;

use autopilot_contracts::phones::{accepted, accepted_templates, AttachedDeviceView, PhoneHolder, PhonePermission, PhonePlatform, PhoneReport, PhoneState, PhonesReport};
use autopilot_contracts::stream::StreamHintKind;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::domain::devices::{facts_of, record_facts};
use crate::domain::ids::new_id;

/// How often removing a run's apps may fail before a person is asked to.
const MAX_FAILURES: i32 = 3;

/// Stores the phones connected to a computer, and says whether anything changed. A phone two workers see stays with the
/// one that had it first, for as long as that one is connected and sees it.
pub async fn record_report(db: &PgPool, parent_id: &str, report: PhonesReport) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let mut changed = false;
    let mut here: Vec<String> = Vec::new();
    let mut makes = accepted_templates(report.makes.clone());
    let on_made: bool = sqlx::query_scalar("select exists (select 1 from made_devices where device_id = $1)").bind(parent_id).fetch_one(&mut *tx).await?;
    let store = if on_made {
        // A run elsewhere could take an Android one from it, and a made device serves only its own workstream.
        makes.retain(|template| template.platform == PhonePlatform::Ios);
        "update made_devices set makes = $2 where device_id = $1 and makes is distinct from $2"
    } else {
        "update hosts h set makes = $2 from runtimes rt where rt.id = $1 and h.id = rt.host_id and h.makes is distinct from $2"
    };
    changed |= sqlx::query(store)
        .bind(parent_id)
        .bind(sqlx::types::Json(makes))
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0;
    for phone in accepted(report) {
        let state = if phone.attention.is_some() { PhoneState::Attention } else { PhoneState::Ready };
        if !phone.physical {
            changed |= made(&mut tx, parent_id, &phone, state).await?;
            continue;
        }
        if on_made {
            continue;
        }
        let row: Option<(String, bool)> = sqlx::query_as(
            "with before as (select * from attached_devices where platform = $3 and hardware_id = $5)
             insert into attached_devices as d (id, parent_id, platform, physical, hardware_id, name, state, attention) values ($1, $2, $3, $4, $5, coalesce($6, $9), $7, $8)
             on conflict (platform, hardware_id) do update
                set parent_id = excluded.parent_id, name = coalesce($6, d.name), state = excluded.state, attention = excluded.attention, seen_at = now()
              where d.parent_id = excluded.parent_id or d.state = 'absent' or not exists (select 1 from runtimes where id = d.parent_id and status = 'online')
             returning id, not exists (select 1 from before b where (b.parent_id, b.name, b.state) = ($2, coalesce($6, b.name), $7) and b.attention is not distinct from $8)",
        )
        .bind(new_id("phone"))
        .bind(parent_id)
        .bind(phone.platform.as_str())
        .bind(phone.physical)
        .bind(&phone.hardware_id)
        .bind(&phone.name)
        .bind(state.as_str())
        .bind(&phone.attention)
        .bind(format!("{} phone", phone.platform.label()))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, differs)) = row else { continue };
        changed |= differs;
        if phone.name.is_some() {
            changed |= record_facts(&mut tx, &id, &phone.facts).await?;
        }
        here.push(id);
    }
    let gone = sqlx::query("update attached_devices set state = 'absent', attention = null where parent_id = $1 and template is null and state <> 'absent' and id <> all($2)")
        .bind(parent_id)
        .bind(&here)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    changed |= gone > 0;
    if changed {
        crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    }
    tx.commit().await?;
    Ok(changed)
}

/// Stores what a computer says about an emulator or simulator that it was told to make. One the server does not know is left
/// out, and the computer deletes it.
async fn made(tx: &mut PgConnection, parent_id: &str, device: &PhoneReport, state: PhoneState) -> sqlx::Result<bool> {
    let row: Option<(String, bool)> = sqlx::query_as(
        "with before as (select * from attached_devices where platform = $2 and hardware_id = $3)
         update attached_devices d set state = $4, attention = $5, address = $6, seen_at = now()
          where d.platform = $2 and d.hardware_id = $3 and d.parent_id = $1 and d.template is not null and d.state <> 'removing'
         returning d.id, not exists (select 1 from before b where b.state = $4 and b.attention is not distinct from $5 and b.address is not distinct from $6)",
    )
    .bind(parent_id)
    .bind(device.platform.as_str())
    .bind(&device.hardware_id)
    .bind(state.as_str())
    .bind(&device.attention)
    .bind(&device.address)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, differs)) = row else { return Ok(false) };
    Ok(record_facts(tx, &id, &device.facts).await? || differs)
}

/// Every known phone, under the computer it is connected to or was last.
pub async fn by_parent(db: &mut PgConnection) -> sqlx::Result<HashMap<String, Vec<AttachedDeviceView>>> {
    let rows = sqlx::query(
        "select d.*, rt.status = 'online' as reachable, h.state as hold, h.run_id, h.failures, h.problem, r.workstream_id, w.title
           from attached_devices d join runtimes rt on rt.id = d.parent_id
           left join device_holds h on h.device_id = d.id left join runs r on r.id = h.run_id left join workstreams w on w.id = r.workstream_id
          order by d.created_at, d.id",
    )
    .fetch_all(&mut *db)
    .await?;
    let ids = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<Vec<String>>>()?;
    let mut facts = facts_of(db, &ids).await?;
    let mut phones: HashMap<String, Vec<AttachedDeviceView>> = HashMap::new();
    for (row, id) in rows.iter().zip(ids) {
        let text = |column: &str| row.try_get::<String, _>(column);
        let Some(platform) = PhonePlatform::from_wire(&text("platform")?) else { continue };
        let state = PhoneState::from_wire(&text("state")?).filter(|_| row.try_get("reachable").unwrap_or(false)).unwrap_or(PhoneState::Absent);
        let optional = |column: &str| row.try_get::<Option<String>, _>(column);
        let hold = optional("hold")?;
        let uncleaned = optional("problem")?.filter(|_| hold.as_deref() == Some("cleaning") && row.try_get("failures").is_ok_and(|failures: i32| failures >= MAX_FAILURES));
        let (state, attention) = match (state, uncleaned) {
            (PhoneState::Ready, Some(problem)) => (PhoneState::Attention, Some(problem)),
            (PhoneState::Attention, _) => (state, optional("attention")?),
            _ => (state, None),
        };
        let holder = match (hold.as_deref(), optional("run_id")?, optional("workstream_id")?) {
            (Some("held"), Some(run_id), Some(workstream_id)) => Some(PhoneHolder { run_id, workstream_id, title: optional("title")?.unwrap_or_default() }),
            _ => None,
        };
        phones.entry(text("parent_id")?).or_default().push(AttachedDeviceView {
            facts: facts.remove(&id).unwrap_or_default(),
            id,
            name: text("name")?,
            platform,
            physical: row.try_get("physical")?,
            allowed: PhonePermission::from_wire(&text("allowed")?).unwrap_or_default(),
            state,
            attention,
            seen_at: iso(row.try_get("seen_at")?),
            holder,
        });
    }
    Ok(phones)
}

/// Keeps what a person answered about a phone; false when there is no such phone.
pub async fn permit(db: &PgPool, id: &str, allowed: PhonePermission) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let known = sqlx::query("update attached_devices set allowed = $2 where id = $1").bind(id).bind(allowed.as_str()).execute(&mut *tx).await?.rows_affected() > 0;
    if known {
        crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    }
    tx.commit().await?;
    Ok(known)
}
