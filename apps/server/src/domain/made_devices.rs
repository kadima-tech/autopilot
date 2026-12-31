//! Devices that hosts make on demand. The database says what should exist, and each host keeps exactly that. A device lives
//! while something claims it; nothing is destroyed before its unpushed work is safe.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::devices::{DeviceFact, DeviceFactView, DeviceHostView, DeviceReport};
use autopilot_contracts::made_devices::{
    checked_template, DeviceRescue, DevicesMade, DevicesReport, Driver, FoundState, MadeDeviceView, MadeState, MadeTemplateSave, MadeTemplateView, WantedDevice,
};
use autopilot_contracts::needs::{Comparison, Condition};
use autopilot_contracts::phones::MAX_MADE;
use autopilot_contracts::project_services::docker_readiness;
use autopilot_contracts::runtime_identity::{normalize_runtime_public_key, runtime_fingerprint};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row as _};
use tokio::sync::Notify;

use crate::auth::safe_equal;
use crate::db::stored_json;
use crate::domain::device_holds;
use crate::domain::env_switch;
use crate::domain::ids::{new_id, random_uuid};
use crate::domain::lease_fence::{end_with_device, lock_workstreams_on};
use crate::domain::store::append_workstream;
use crate::domain::worker_hub::WorkerHub;
use crate::stream::publish_hint;

/// The templates that every install starts with, in the order they are tried.
pub const BUILT_IN: [&str; 5] = ["template_linux", "template_linux_micro", "template_linux_firecracker", "template_macos", "template_macos_xcode"];
/// The worker capability of a host that makes devices.
pub const CAPABILITY: &str = "makesDevices";
/// How long an unused device stays awake.
const AWAKE: &str = "10 minutes";
/// How long nothing is made from a template on a host where it failed.
const BACKOFF: &str = "5 minutes";
/// How long a device is kept whose work could not be saved.
const RESCUE_DAYS: &str = "1 day";
/// How long a device may take to connect once it runs.
const ENROL_LIMIT: &str = "5 minutes";
const RESCUE_LIMIT: Duration = Duration::from_secs(10 * 60);
const RESCUE_AGAIN: Duration = Duration::from_secs(60);
const OPEN_TICK: Duration = Duration::from_secs(2);
const IDLE_TICK: Duration = Duration::from_secs(30);
const SYSTEM: &str = "system";

/// What this process does for the made devices.
#[derive(Default)]
pub struct Making {
    wanted: Notify,
    /// What each host was last told, on which connection.
    sent: Mutex<HashMap<String, (u64, String)>>,
    /// Devices being asked for their work, and when one was last asked.
    rescuing: Mutex<HashMap<String, std::time::Instant>>,
}

/// A device that is not gone.
#[derive(Clone, Debug)]
pub struct Made {
    pub device_id: String,
    pub name: String,
    pub made_by: String,
    pub template_id: String,
    pub driver: Option<Driver>,
    pub state: MadeState,
    pub awake: bool,
    pub detail: Option<String>,
    /// The workstreams it was made for; a switch counts as the workstream of its run.
    pub workstreams: Vec<String>,
    /// Nothing holds or awaits it now.
    pub idle: bool,
    pub used_at: f64,
}

impl Made {
    /// What is happening to a device that no run can use yet.
    pub fn doing(&self) -> String {
        match (&self.detail, self.awake, self.state) {
            (Some(detail), _, MadeState::Creating) => format!("{} is being made: {detail}", self.name),
            (None, _, MadeState::Creating) => format!("{} is starting.", self.name),
            (Some(detail), _, MadeState::Ready) => format!("{} is waking up: {detail}.", self.name),
            (_, false, _) => format!("{} is waking up.", self.name),
            _ => format!("Waiting for {} to connect.", self.name),
        }
    }
}

/// A device that may give way for another on its host.
#[derive(Clone, Debug, PartialEq)]
pub struct Spare {
    pub id: String,
    pub used_at: f64,
    /// What it was made with; null for an emulator or simulator, which shares the host's room with the made devices.
    pub driver: Option<Driver>,
    /// The workstreams a made device is for.
    pub workstreams: Vec<String>,
}

/// How full a host is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Room {
    /// Everything made there that is not gone yet, also what is still being made or deleted.
    pub used: usize,
    /// How many of those are on their way out.
    pub leaving: usize,
    /// The same two counts for each driver.
    pub made_with: HashMap<Driver, (usize, usize)>,
    pub spare: Vec<Spare>,
}

impl Room {
    fn count(&mut self, driver: Option<Driver>, leaving: bool) {
        self.used += 1;
        self.leaving += usize::from(leaving);
        if let Some(driver) = driver {
            let (used, going) = self.made_with.entry(driver).or_default();
            *used += 1;
            *going += usize::from(leaving);
        }
    }

    /// The host has as many made with this driver as it may, whatever other room it has.
    fn is_full_of(&self, driver: Driver) -> bool {
        driver.limit() < MAX_MADE && self.made_with.get(&driver).is_some_and(|(used, _)| *used >= driver.limit())
    }

    fn fits(&self, driver: Driver) -> bool {
        self.used < MAX_MADE && !self.is_full_of(driver)
    }

    fn is_clearing(&self, driver: Driver) -> bool {
        if self.is_full_of(driver) { self.made_with.get(&driver).is_some_and(|(_, leaving)| *leaving > 0) } else { self.leaving > 0 }
    }

    /// Those that make room for a device of this driver by going.
    fn spare_for(&self, driver: Driver) -> impl Iterator<Item = &Spare> {
        let only = self.is_full_of(driver).then_some(driver);
        self.spare.iter().filter(move |spare| only.is_none() || spare.driver == only)
    }

    /// What it has as many of as it may, when no device of this driver fits.
    pub fn full_of(&self, driver: Driver) -> String {
        if self.is_full_of(driver) { format!("{} macOS virtual machines", driver.limit()) } else { format!("{MAX_MADE} devices") }
    }
}

/// Everything about made devices that placement decides with.
#[derive(Default)]
pub struct Stock {
    pub templates: Vec<MadeTemplateView>,
    pub made: Vec<Made>,
    pub rooms: HashMap<String, Room>,
    /// Why making a template last failed on a host, by template and host.
    pub failed: HashMap<(String, String), String>,
}

/// What the worker on a computer can make devices with now.
pub fn drivers(capabilities: &Value, host: Option<&DeviceHostView>) -> Vec<Driver> {
    let listed: Vec<Driver> = match (capabilities.get(CAPABILITY), capabilities.get("deviceDrivers").and_then(Value::as_array)) {
        (Some(Value::Bool(true)), Some(names)) => names.iter().filter_map(|name| Driver::parse(name.as_str()?)).collect(),
        (Some(Value::Bool(true)), None) => vec![Driver::Docker],
        _ => Vec::new(),
    };
    let ready = |driver: &Driver| host.is_some_and(|host| host.drivers.iter().any(|known| known.ready && known.driver == driver.as_str()));
    listed.into_iter().filter(ready).collect()
}

/// Why a computer cannot run a project's services for the devices it makes.
pub fn services_problem(capabilities: &Value) -> Option<String> {
    if capabilities.get("deviceServices") != Some(&Value::Bool(true)) {
        return Some("its worker does not run services for the devices it makes; update the worker".into());
    }
    docker_readiness(capabilities).err()
}

/// The hosts that can make a device, and with what.
pub fn makers(hosts: &[(String, MadeTemplateView)]) -> Vec<(String, Driver)> {
    hosts.iter().filter_map(|(host, template)| Some((host.clone(), template.driver()?))).collect()
}

fn template_of(row: &PgRow) -> sqlx::Result<MadeTemplateView> {
    Ok(MadeTemplateView {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        name: row.try_get("name")?,
        driver: row.try_get("driver")?,
        image: row.try_get("image")?,
        cpus: i64::from(row.try_get::<i32, _>("cpus")?),
        memory_mb: i64::from(row.try_get::<i32, _>("memory_mb")?),
        facts: serde_json::from_value(stored_json(&row.try_get("facts")?)).unwrap_or_default(),
        problem: row.try_get("problem")?,
    })
}

pub async fn templates(db: impl sqlx::PgExecutor<'_>) -> sqlx::Result<Vec<MadeTemplateView>> {
    sqlx::query("select * from device_templates order by project_id nulls first, created_at, id").fetch_all(db).await?.iter().map(template_of).collect()
}

/// Keeps a template, in place of one with the same name in the same project.
pub async fn save_template(db: &PgPool, save: &MadeTemplateSave) -> Result<Result<(), String>> {
    let template = match checked_template(save) {
        Ok(template) => template,
        Err(problem) => return Ok(Err(problem)),
    };
    if let Some(project) = &template.project_id {
        let known: bool = sqlx::query_scalar("select exists (select 1 from projects where id = $1)").bind(project).fetch_one(db).await?;
        if !known {
            return Ok(Err("Unknown project".into()));
        }
    }
    let mut tx = db.begin().await?;
    let replaced: Option<String> = sqlx::query_scalar("delete from device_templates where lower(name) = lower($1) and project_id is not distinct from $2 returning id")
        .bind(&template.name)
        .bind(&template.project_id)
        .fetch_optional(&mut *tx)
        .await?;
    sqlx::query("insert into device_templates (id, project_id, name, driver, image, cpus, memory_mb, facts) values ($1, $2, $3, $4, $5, $6, $7, $8)")
        .bind(replaced.unwrap_or_else(|| new_id("template")))
        .bind(&template.project_id)
        .bind(&template.name)
        .bind(&template.driver)
        .bind(&template.image)
        .bind(template.cpus as i32)
        .bind(template.memory_mb as i32)
        .bind(json!(template.facts))
        .execute(&mut *tx)
        .await?;
    publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// Devices that were made from it stay as they are.
pub async fn delete_template(db: &PgPool, id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("delete from device_templates where id = $1").bind(id).execute(db).await?.rows_affected() > 0)
}

const LEASED: &str = "exists (select 1 from leases l where l.runtime_id = m.device_id and l.status = 'active')";
const EXPECTED: &str = "exists (select 1 from env_switches s where s.to_runtime_id = m.device_id and s.status in ('preparing', 'ready'))";

/// The workstreams a device was made for.
const WORKSTREAMS: &str = "select c.holder_id from device_claims c where c.device_id = m.device_id and c.holder_kind = 'workstream'
     union select s.workstream_id from device_claims c join env_switches s on s.id = c.holder_id where c.device_id = m.device_id and c.holder_kind = 'switch'";

async fn alive(tx: &mut PgConnection) -> sqlx::Result<Vec<Made>> {
    let rows = sqlx::query(&format!(
        "select m.device_id, rt.name, m.made_by, m.template_id, m.driver, m.state, m.awake, m.detail, extract(epoch from m.used_at)::float8 as used_at,
                not {LEASED} and not {EXPECTED} as idle,
                array({WORKSTREAMS}) as workstreams
           from made_devices m join runtimes rt on rt.id = m.device_id where m.state <> 'gone' order by m.created_at, m.device_id"
    ))
    .fetch_all(tx)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Made {
                device_id: row.try_get("device_id")?,
                name: row.try_get("name")?,
                made_by: row.try_get("made_by")?,
                template_id: row.try_get("template_id")?,
                driver: Driver::parse(&row.try_get::<String, _>("driver")?),
                state: MadeState::from_wire(&row.try_get::<String, _>("state")?).unwrap_or(MadeState::Draining),
                awake: row.try_get("awake")?,
                detail: row.try_get("detail")?,
                workstreams: row.try_get("workstreams")?,
                idle: row.try_get("idle")?,
                used_at: row.try_get("used_at")?,
            })
        })
        .collect()
}

async fn rooms(tx: &mut PgConnection, made: &[Made]) -> sqlx::Result<HashMap<String, Room>> {
    let mut rooms: HashMap<String, Room> = HashMap::new();
    for device in made {
        let room = rooms.entry(device.made_by.clone()).or_default();
        room.count(device.driver, device.state == MadeState::Draining);
        if device.state == MadeState::Ready && device.idle {
            room.spare.push(Spare { id: device.device_id.clone(), used_at: device.used_at, driver: device.driver, workstreams: device.workstreams.clone() });
        }
    }
    let phones: Vec<(String, String, String, f64, bool)> = sqlx::query_as(
        "select d.id, d.parent_id, d.state, extract(epoch from d.used_at)::float8, exists (select 1 from device_holds h where h.device_id = d.id)
           from attached_devices d where d.template is not null order by d.id",
    )
    .fetch_all(tx)
    .await?;
    for (id, on, state, used_at, held) in phones {
        let room = rooms.entry(on).or_default();
        room.count(None, state == "removing");
        if !held && matches!(state.as_str(), "ready" | "attention") {
            room.spare.push(Spare { id, used_at, driver: None, workstreams: Vec::new() });
        }
    }
    Ok(rooms)
}

pub async fn stock(db: &PgPool) -> sqlx::Result<Stock> {
    let mut conn = db.acquire().await?;
    let templates = templates(&mut *conn).await?;
    let made = alive(&mut conn).await?;
    let rooms = rooms(&mut conn, &made).await?;
    let failed: Vec<(String, String, String)> = sqlx::query_as(&format!(
        "select template_id, made_by, problem from made_devices where problem is not null and drained_at > now() - interval '{BACKOFF}' and state in ('draining', 'gone') order by drained_at"
    ))
    .fetch_all(&mut *conn)
    .await?;
    Ok(Stock { templates, made, rooms, failed: failed.into_iter().map(|(template, on, problem)| ((template, on), problem)).collect() })
}

/// What a device is made for.
#[derive(Clone, Copy)]
pub enum For<'a> {
    Workstream(&'a str),
    Switch(&'a str),
}

impl For<'_> {
    fn claim(&self) -> (&'static str, &str) {
        match self {
            For::Workstream(id) => ("workstream", id),
            For::Switch(id) => ("switch", id),
        }
    }
}

/// Writes a device and its claim down before its host hears of it. `None` when the host is full after all.
pub async fn create(hub: &WorkerHub, host: &str, template: &MadeTemplateView, holder: For<'_>) -> Result<Option<String>> {
    let mut tx = device_holds::alone(hub.pool()).await?;
    let (kind, holder_id) = holder.claim();
    let known: Option<String> = sqlx::query_scalar(
        "select m.device_id from device_claims c join made_devices m on m.device_id = c.device_id
          where c.holder_kind = $1 and c.holder_id = $2 and m.template_id = $3 and m.state in ('creating', 'ready') limit 1",
    )
    .bind(kind)
    .bind(holder_id)
    .bind(&template.id)
    .fetch_optional(&mut *tx)
    .await?;
    if known.is_some() {
        return Ok(known);
    }
    let made = alive(&mut tx).await?;
    let Some(driver) = template.driver() else { return Ok(None) };
    if rooms(&mut tx, &made).await?.get(host).is_some_and(|room| !room.fits(driver)) {
        return Ok(None);
    }
    let id = new_id("made");
    let name = format!("{} {}", template.name, &id[id.len() - 4..]);
    sqlx::query(
        "insert into runtimes (id, host_id, kind, name, os, arch, status, token, approval_state, approved_by, approved_at, max_concurrent)
         select $1, coalesce(host_id, 'host_' || id), $5, $2, $6, arch, 'offline', $3, 'approved', 'autopilot', now(), 1 from runtimes where id = $4",
    )
    .bind(&id)
    .bind(&name)
    .bind(random_uuid())
    .bind(host)
    .bind(driver.kind().as_str())
    .bind(driver.os())
    .execute(&mut *tx)
    .await?;
    sqlx::query("insert into made_devices (device_id, made_by, template_id, template, driver, image, cpus, memory_mb, ticket) values ($1, $2, $3, $4, $5, $6, $7, $8, $9)")
        .bind(&id)
        .bind(host)
        .bind(&template.id)
        .bind(&template.name)
        .bind(&template.driver)
        .bind(&template.image)
        .bind(template.cpus as i32)
        .bind(template.memory_mb as i32)
        .bind(random_uuid())
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into device_claims (device_id, holder_kind, holder_id) values ($1, $2, $3)").bind(&id).bind(kind).bind(holder_id).execute(&mut *tx).await?;
    let arch: Option<String> = sqlx::query_scalar("select arch from runtimes where id = $1").bind(host).fetch_one(&mut *tx).await?;
    for fact in template.promised(arch.as_deref().unwrap_or_default()) {
        sqlx::query("insert into device_facts (device_id, key, source, value) values ($1, $2, 'template', $3)").bind(&id).bind(&fact.key).bind(&fact.value).execute(&mut *tx).await?;
    }
    publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    tx.commit().await?;
    println!("[server] {host} makes {name} ({id}) from {}", template.image);
    hub.making.wanted.notify_one();
    Ok(Some(id))
}

/// Has a spare one give way, unless a run got it in the meantime.
pub async fn give_way(hub: &WorkerHub, spare: &Spare) -> Result<()> {
    let mut tx = device_holds::alone(hub.pool()).await?;
    give_way_in(&mut tx, spare).await?;
    tx.commit().await?;
    hub.making.wanted.notify_one();
    device_holds::look(hub);
    Ok(())
}

async fn give_way_in(tx: &mut PgConnection, spare: &Spare) -> sqlx::Result<()> {
    let sql = if spare.driver.is_none() {
        "update attached_devices d set state = 'removing', attention = null where id = $1 and not exists (select 1 from device_holds h where h.device_id = d.id)".to_owned()
    } else {
        format!("update made_devices m set state = 'draining', drained_at = now(), detail = 'It gives way for other work.' where device_id = $1 and state = 'ready' and not {LEASED} and not {EXPECTED}")
    };
    if sqlx::query(&sql).bind(&spare.id).execute(&mut *tx).await?.rows_affected() > 0 {
        if spare.driver.is_some() {
            sqlx::query("delete from device_claims where device_id = $1").bind(&spare.id).execute(&mut *tx).await?;
        }
        publish_hint(tx, StreamHintKind::Runtime).await?;
    }
    Ok(())
}

/// The made devices that take room on each host, and which of them could give way for an emulator there.
pub(crate) async fn beside_phones(tx: &mut PgConnection) -> sqlx::Result<HashMap<String, usize>> {
    let counts: Vec<(String, i64)> = sqlx::query_as("select made_by, count(*)::bigint from made_devices where state <> 'gone' group by made_by").fetch_all(tx).await?;
    Ok(counts.into_iter().map(|(host, count)| (host, count as usize)).collect())
}

/// Has the made device unused longest on this host give way for an emulator, unless one is on its way out already.
pub(crate) async fn make_room_for_phone(tx: &mut PgConnection, host: &str) -> sqlx::Result<()> {
    let made = alive(&mut *tx).await?;
    let Some(room) = rooms(&mut *tx, &made).await?.remove(host) else { return Ok(()) };
    let oldest = room.spare.iter().filter(|spare| spare.driver.is_some()).min_by(|a, b| a.used_at.total_cmp(&b.used_at));
    match oldest {
        Some(spare) if room.leaving == 0 && room.used >= MAX_MADE => give_way_in(tx, spare).await,
        _ => Ok(()),
    }
}

/// Wakes a suspended device for work that waits for it.
pub async fn wake(hub: &WorkerHub, device_id: &str) -> sqlx::Result<()> {
    let woken = sqlx::query("update made_devices set awake = true, used_at = now() where device_id = $1 and state in ('ready', 'draining') and not awake").bind(device_id).execute(hub.pool()).await?;
    if woken.rows_affected() > 0 {
        hub.making.wanted.notify_one();
    }
    Ok(())
}

/// A run was placed on a computer: a made one now belongs to its workstream, and others made for it are left.
pub async fn placed(db: &PgPool, workstream_id: &str, runtime_id: &str) -> sqlx::Result<()> {
    sqlx::query("update made_devices set used_at = now() where device_id = $1").bind(runtime_id).execute(db).await?;
    sqlx::query("delete from device_claims where holder_kind = 'workstream' and holder_id = $1 and device_id <> $2 and exists (select 1 from made_devices where device_id = $2)")
        .bind(workstream_id)
        .bind(runtime_id)
        .execute(db)
        .await
        .map(drop)
}

/// A run moved with all its work, as part of the transaction that moves its lease.
pub async fn moved(tx: &mut PgConnection, workstream_id: &str, from: &str, to: &str) -> sqlx::Result<()> {
    sqlx::query("update made_devices set saved = true where device_id = $1").bind(from).execute(&mut *tx).await?;
    sqlx::query("delete from device_claims where holder_kind = 'workstream' and holder_id = $1 and device_id <> $2").bind(workstream_id).bind(to).execute(&mut *tx).await?;
    sqlx::query("delete from device_claims where holder_kind = 'switch' and device_id = $1").bind(to).execute(&mut *tx).await?;
    sqlx::query("insert into device_claims (device_id, holder_kind, holder_id) select device_id, 'workstream', $2 from made_devices where device_id = $1 on conflict do nothing")
        .bind(to)
        .bind(workstream_id)
        .execute(tx)
        .await
        .map(drop)
}

/// Where a made device is and what is happening to it; `None` for a computer of the user's own.
pub async fn state_of(db: &PgPool, id: &str) -> sqlx::Result<Option<(MadeState, String)>> {
    let made: Option<(String, Option<String>)> = sqlx::query_as("select state, coalesce(problem, detail) from made_devices where device_id = $1").bind(id).fetch_optional(db).await?;
    Ok(made.map(|(state, detail)| (MadeState::from_wire(&state).unwrap_or(MadeState::Gone), detail.unwrap_or_else(|| "it is starting".into()))))
}

/// Whether a worker that says hello as a made device may; `None` when that id is no made device. The first hello brings the
/// ticket and the key and token the worker chose; saying it again after a lost answer is safe.
pub async fn admit(db: &PgPool, id: &str, message: &Value, token: &str) -> sqlx::Result<Option<bool>> {
    let row: Option<(String, bool, Option<String>, String)> =
        sqlx::query_as("select m.state, m.awake, m.ticket, rt.token from made_devices m join runtimes rt on rt.id = m.device_id where m.device_id = $1").bind(id).fetch_optional(db).await?;
    let Some((state, awake, ticket, stored)) = row else { return Ok(None) };
    if !awake || state == MadeState::Gone.as_str() || token.len() < 32 {
        return Ok(Some(false));
    }
    let Some(ticket) = ticket else { return Ok(Some(safe_equal(token, &stored))) };
    let key = message["publicKey"].as_str().and_then(normalize_runtime_public_key);
    let Some((key, fingerprint)) = key.and_then(|key| runtime_fingerprint(&key).map(|fingerprint| (key, fingerprint))) else { return Ok(Some(false)) };
    if !message["ticket"].as_str().is_some_and(|presented| safe_equal(presented, &ticket)) {
        return Ok(Some(false));
    }
    let mut tx = db.begin().await?;
    let used = sqlx::query("update made_devices set ticket = null where device_id = $1 and ticket = $2 and state = 'creating'").bind(id).bind(&ticket).execute(&mut *tx).await?;
    if used.rows_affected() == 0 {
        return Ok(Some(false));
    }
    sqlx::query("update runtimes set token = $2, public_key = $3, fingerprint = $4 where id = $1").bind(id).bind(token).bind(key).bind(fingerprint).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some(true))
}

/// What a device lacks of what its template promised and its worker can measure.
fn broken_promise(promised: &[DeviceFactView], measured: &[DeviceFact]) -> Option<String> {
    let measurable = |key: &str| key.starts_with("harness.") || matches!(key, "os" | "arch") || autopilot_contracts::devices::device_probes().iter().any(|probe| probe.key == key);
    let found: Vec<DeviceFactView> = measured.iter().map(|fact| DeviceFactView { key: fact.key.clone(), value: fact.value.clone(), source: autopilot_contracts::devices::FactSource::Probed, checked_at: String::new() }).collect();
    promised.iter().filter(|fact| measurable(&fact.key)).find_map(|fact| {
        let wanted = (fact.value != autopilot_contracts::devices::PRESENT).then(|| (Comparison::Is, fact.value.clone()));
        let condition = Condition { wanted, ..Condition::has(&fact.key) };
        let offer = autopilot_contracts::needs::Offer { device_id: "", name: "", facts: &found, phones: &[], makes: &[] };
        condition.shortfall(offer).map(|lacks| format!("a device made from it does not have {}: {lacks}", condition.words()))
    })
}

/// The worker inside a device said hello. The device is ready, unless its template promised something it lacks.
pub async fn connected(hub: &WorkerHub, id: &str, report: &DeviceReport) -> Result<()> {
    let mut tx = device_holds::alone(hub.pool()).await?;
    let ready: Option<String> = sqlx::query_scalar("update made_devices set state = 'ready', detail = null, used_at = now() where device_id = $1 and state = 'creating' returning template_id")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(template_id) = ready else { return Ok(()) };
    let rows: Vec<(String, String)> = sqlx::query_as("select key, value from device_facts where device_id = $1 and source = 'template'").bind(id).fetch_all(&mut *tx).await?;
    let promised: Vec<DeviceFactView> =
        rows.into_iter().map(|(key, value)| DeviceFactView { key, value, source: autopilot_contracts::devices::FactSource::Template, checked_at: String::new() }).collect();
    if let Some(problem) = broken_promise(&promised, &report.facts) {
        // A check can fail once by chance, so the template is given up when the device before this one lacked the same.
        sqlx::query(
            "update device_templates set problem = $2 where id = $1 and $2 =
               (select problem from made_devices where template_id = $1 and device_id <> $3 and state <> 'creating' order by created_at desc limit 1)",
        )
        .bind(&template_id)
        .bind(&problem)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        drain_failed(&mut tx, id, &problem).await?;
    }
    publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    tx.commit().await?;
    hub.making.wanted.notify_one();
    hub.wake();
    Ok(())
}

/// A device that never held work, or that is lost: there is nothing to save. The caller is
/// [`device_holds::alone`], as the upkeep that ends claims is.
async fn drain_failed(tx: &mut PgConnection, id: &str, problem: &str) -> Result<()> {
    lock_workstreams_on(&mut *tx, id).await?;
    let failed = sqlx::query("update made_devices set state = 'draining', drained_at = coalesce(drained_at, now()), saved = true, problem = $2 where device_id = $1 and state <> 'gone' and not saved")
        .bind(id)
        .bind(problem)
        .execute(&mut *tx)
        .await?;
    if failed.rows_affected() > 0 {
        sqlx::query("delete from device_claims where device_id = $1").bind(id).execute(&mut *tx).await?;
        end_with_device(&mut *tx, id, &format!("its device is gone: {problem}")).await?;
        publish_hint(tx, StreamHintKind::Runtime).await?;
    }
    Ok(())
}

/// Says that a device is gone, which ends the lease on it in the same step.
async fn gone(hub: &WorkerHub, id: &str) -> Result<()> {
    let mut tx = device_holds::alone(hub.pool()).await?;
    lock_workstreams_on(&mut tx, id).await?;
    let ended: Option<Option<String>> =
        sqlx::query_scalar("update made_devices set state = 'gone', gone_at = now(), awake = false, ticket = null where device_id = $1 and state <> 'gone' returning problem").bind(id).fetch_optional(&mut *tx).await?;
    if ended.is_none() {
        return Ok(());
    }
    end_with_device(&mut tx, id, "its device is gone").await?;
    device_holds::forget_on(&mut tx, id).await?;
    sqlx::query("delete from device_claims where device_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("update runtimes set approval_state = 'removed', removed_at = now(), status = 'offline', token = $2 where id = $1").bind(id).bind(random_uuid()).execute(&mut *tx).await?;
    let held: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("select w.id, w.unpushed_sha, rt.name from workstreams w join runtimes rt on rt.id = w.unpushed_runtime_id where w.unpushed_runtime_id = $1").bind(id).fetch_all(&mut *tx).await?;
    for (workstream_id, sha, name) in held {
        let payload = json!({ "reason": "moved", "runtimeName": name.unwrap_or_default(), "sha": sha.unwrap_or_default() });
        append_workstream(&mut tx, &workstream_id, &[("workstream.unpushed.cleared", payload)], SYSTEM).await?;
    }
    publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    tx.commit().await?;
    println!("[server] made device {id} is gone");
    hub.reconcile(Some(id)).await;
    hub.wake();
    Ok(())
}

/// Takes what a host found. What the server wants there is its answer.
pub async fn reported(hub: &WorkerHub, host: &str, conn: u64, report: DevicesReport) -> Result<()> {
    let db = hub.pool();
    let known: Vec<(String, String, bool, bool, String)> =
        sqlx::query_as("select device_id, state, saved, ticket is null, driver from made_devices where made_by = $1 and state <> 'gone'").bind(host).fetch_all(db).await?;
    for (id, state, saved, enrolled, driver) in known {
        let found = report.devices.iter().find(|found| found.device_id == id);
        match found {
            Some(found) if found.state == FoundState::Failed => {
                let problem = found.detail.as_deref().unwrap_or("it does not start");
                let mut tx = device_holds::alone(db).await?;
                drain_failed(&mut tx, &id, problem).await?;
                tx.commit().await?;
                hub.making.wanted.notify_one();
                hub.wake();
            }
            Some(found) => {
                let changed = sqlx::query(
                    "update made_devices set detail = $2, used_at = case state when 'creating' then now() else used_at end where device_id = $1 and state in ('creating', 'ready') and detail is distinct from $2",
                )
                .bind(&id).bind(&found.detail).execute(db).await?;
                if changed.rows_affected() > 0 {
                    publish_hint(&mut *db.acquire().await?, StreamHintKind::Runtime).await?;
                    hub.wake();
                }
            }
            None if report.silent.contains(&driver) => {}
            None if state == MadeState::Draining.as_str() && (saved || !enrolled) => gone(hub, &id).await?,
            None => {}
        }
    }
    send_orders(hub, host, conn, true).await
}

async fn send_orders(hub: &WorkerHub, host: &str, conn: u64, again: bool) -> Result<()> {
    let rows = sqlx::query(&format!(
        "select m.*, rt.name,
                (select coalesce(jsonb_agg(jsonb_build_object('workstreamId', w.id, 'projectId', w.project_id) order by w.id), '[]') from workstreams w where w.id in ({WORKSTREAMS})) as serves
           from made_devices m join runtimes rt on rt.id = m.device_id
          where m.made_by = $1 and m.state <> 'gone' and not (m.state = 'draining' and (m.saved or m.ticket is not null)) order by m.created_at, m.device_id"
    ))
    .bind(host)
    .fetch_all(hub.pool())
    .await?;
    let wanted = rows.iter().map(|row| {
        Ok(WantedDevice {
            device_id: row.try_get("device_id")?,
            name: row.try_get("name")?,
            driver: row.try_get("driver")?,
            image: row.try_get("image")?,
            cpus: i64::from(row.try_get::<i32, _>("cpus")?),
            memory_mb: i64::from(row.try_get::<i32, _>("memory_mb")?),
            awake: row.try_get("awake")?,
            ticket: row.try_get("ticket")?,
            serves: Some(row.try_get::<sqlx::types::Json<_>, _>("serves")?.0),
        })
    });
    let mut message = serde_json::to_value(DevicesMade { devices: wanted.collect::<sqlx::Result<_>>()? })?;
    message["type"] = json!("devices.made");
    let text = message.to_string();
    let told = hub.making.sent.lock().unwrap_or_else(PoisonError::into_inner).insert(host.to_owned(), (conn, text.clone()));
    if again || told != Some((conn, text.clone())) {
        hub.send_text(conn, text);
    }
    Ok(())
}

/// Drops the claims of what has ended, and drains what nothing claims or uses any more.
async fn settle(tx: &mut PgConnection) -> sqlx::Result<bool> {
    let mut changed = 0;
    for step in [
        "delete from device_claims c where c.holder_kind = 'switch' and not exists (select 1 from env_switches s where s.id = c.holder_id and s.status in ('preparing', 'ready'))".to_owned(),
        "delete from device_claims c where c.holder_kind = 'workstream' and not exists (select 1 from workstreams w where w.id = c.holder_id and not w.archived and w.status is distinct from 'done')".to_owned(),
        format!("update made_devices m set used_at = now() where m.state = 'ready' and m.used_at < now() - interval '20 seconds' and ({LEASED} or {EXPECTED})"),
        format!(
            "update made_devices m set state = 'draining', drained_at = now(), detail = null
              where m.state in ('creating', 'ready') and not {LEASED} and not exists (select 1 from device_claims c where c.device_id = m.device_id)"
        ),
        format!("update made_devices m set awake = false where m.state = 'ready' and m.awake and m.used_at < now() - interval '{AWAKE}' and not {LEASED} and not {EXPECTED}"),
    ] {
        changed += sqlx::query(&step).execute(&mut *tx).await?.rows_affected();
    }
    if changed > 0 {
        publish_hint(tx, StreamHintKind::Runtime).await?;
    }
    Ok(changed > 0)
}

/// What a drained device may still hold: the workstream it last worked for, if no other computer has worked on it since.
async fn last_work(db: &PgPool, device_id: &str) -> sqlx::Result<Option<(String, String, String)>> {
    sqlx::query_as(
        "select r.id, r.workstream_id, l.id from leases l join runs r on r.id = l.run_id
          where l.runtime_id = $1
            and not exists (select 1 from leases later join runs o on o.id = later.run_id where o.workstream_id = r.workstream_id and later.created_at > l.created_at and later.runtime_id <> $1)
          order by l.created_at desc limit 1",
    )
    .bind(device_id)
    .fetch_optional(db)
    .await
}

async fn mark_saved(db: &PgPool, device_id: &str) -> sqlx::Result<()> {
    sqlx::query("update made_devices set saved = true where device_id = $1").bind(device_id).execute(db).await.map(drop)
}

/// Has a drained device send what was never pushed, and marks it saved once the server has it.
async fn rescue(hub: &WorkerHub, device_id: &str) -> Result<()> {
    let db = hub.pool();
    let Some((run_id, workstream_id, lease_id)) = last_work(db, device_id).await? else { return Ok(mark_saved(db, device_id).await?) };
    if !hub.is_open(device_id) {
        return Ok(wake(hub, device_id).await?);
    }
    let (switch_id, token) = (new_id("switch"), random_uuid());
    env_switch::open_rescue(db, &switch_id, &run_id, &workstream_id, &lease_id, device_id, &token).await?;
    let ask = DeviceRescue {
        request_id: String::new(),
        workstream_id,
        package_url: env_switch::package_url(&switch_id),
        switch_id: switch_id.clone(),
        token,
        recipients: env_switch::recipients(db).await?,
    };
    let answer = hub.rescue_work(device_id, ask, RESCUE_LIMIT).await;
    let kept = env_switch::close_rescue(db, &switch_id).await?;
    if answer.ok {
        mark_saved(db, device_id).await?;
        println!("[server] {device_id}: {}", if kept { "its unpushed work is saved" } else { "it has nothing to save" });
    } else {
        eprintln!("[server] could not save the work on {device_id} yet: {}", answer.detail);
    }
    Ok(())
}

/// Gives up on devices whose work could not be saved in time, and tells the user.
async fn give_up(db: &PgPool) -> Result<()> {
    let late: Vec<(String, String)> = sqlx::query_as(&format!(
        "update made_devices m set saved = true from runtimes rt where rt.id = m.device_id and m.state = 'draining' and not m.saved and m.drained_at < now() - interval '{RESCUE_DAYS}' returning m.device_id, rt.name"
    ))
    .fetch_all(db)
    .await?;
    for (id, name) in late {
        if let Some((run_id, workstream_id, _)) = last_work(db, &id).await? {
            let message = format!("{name} was deleted. Its work could not be saved for a day, so what this run did not push is lost.");
            crate::domain::workstream_lifecycle::append(db, &workstream_id, &[("run.progress", json!({ "runId": run_id, "message": message }))], SYSTEM).await?;
        }
    }
    Ok(())
}

/// Moves every made device along. True while one is on its way somewhere.
async fn advance(hub: &Arc<WorkerHub>) -> Result<bool> {
    let db = hub.pool();
    let mut tx = device_holds::alone(db).await?;
    let changed = settle(&mut tx).await?;
    let silent: Vec<String> = sqlx::query_scalar(&format!(
        "select m.device_id from made_devices m join runtimes h on h.id = m.made_by where m.state = 'creating' and m.detail is null and h.status = 'online' and m.used_at < now() - interval '{ENROL_LIMIT}'"
    ))
    .fetch_all(&mut *tx)
    .await?;
    for id in silent {
        drain_failed(&mut tx, &id, "its worker did not connect").await?;
    }
    tx.commit().await?;
    give_up(db).await?;
    let asleep: Vec<String> = sqlx::query_scalar("select device_id from made_devices where state = 'ready' and not awake").fetch_all(db).await?;
    for id in asleep {
        hub.put_to_sleep(&id);
    }
    let orphans: Vec<String> =
        sqlx::query_scalar("select m.device_id from made_devices m join runtimes h on h.id = m.made_by where m.state <> 'gone' and h.approval_state in ('removed', 'rejected')").fetch_all(db).await?;
    for id in orphans {
        gone(hub, &id).await?;
    }
    for id in sqlx::query_scalar::<_, String>("select device_id from made_devices where state = 'draining' and not saved and ticket is null").fetch_all(db).await? {
        let due = {
            let mut rescuing = hub.making.rescuing.lock().unwrap_or_else(PoisonError::into_inner);
            let due = rescuing.get(&id).is_none_or(|asked| asked.elapsed() > RESCUE_AGAIN);
            if due {
                rescuing.insert(id.clone(), std::time::Instant::now() + RESCUE_LIMIT);
            }
            due
        };
        if due {
            let hub = hub.clone();
            tokio::spawn(async move {
                if let Err(err) = rescue(&hub, &id).await {
                    eprintln!("[server] could not save the work on {id} yet: {err:#}");
                }
                let connected = hub.is_open(&id);
                let mut rescuing = hub.making.rescuing.lock().unwrap_or_else(PoisonError::into_inner);
                if connected { rescuing.insert(id, std::time::Instant::now()) } else { rescuing.remove(&id) };
                hub.making.wanted.notify_one();
            });
        }
    }
    let hosts: HashSet<String> = sqlx::query_scalar::<_, String>("select distinct made_by from made_devices where state <> 'gone'").fetch_all(db).await?.into_iter().collect();
    for (conn, runtime_id, ..) in hub.leasing_connections() {
        let told = hub.making.sent.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&runtime_id);
        if told || hosts.contains(&runtime_id) {
            send_orders(hub, &runtime_id, conn, false).await?;
        }
    }
    if changed {
        hub.wake();
    }
    Ok(sqlx::query_scalar("select exists (select 1 from made_devices where state in ('creating', 'draining') or (state = 'ready' and awake))").fetch_one(db).await?)
}

/// Looks after the made devices until the server stops.
pub async fn run(hub: Arc<WorkerHub>) {
    loop {
        let busy = advance(&hub).await.unwrap_or_else(|err| {
            eprintln!("[server] could not look after the devices hosts made; it is tried again: {err:#}");
            true
        });
        let _ = tokio::time::timeout(if busy { OPEN_TICK } else { IDLE_TICK }, hub.making.wanted.notified()).await;
    }
}

/// What a list of devices says about the made ones.
pub async fn views(db: &mut PgConnection) -> sqlx::Result<HashMap<String, MadeDeviceView>> {
    let rows = sqlx::query(
        "select m.*, (select w.title from device_claims c join workstreams w on w.id = c.holder_id where c.device_id = m.device_id and c.holder_kind = 'workstream' limit 1) as workstream
           from made_devices m where m.state <> 'gone'",
    )
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            let view = MadeDeviceView {
                made_by: row.try_get("made_by")?,
                template: row.try_get("template")?,
                state: MadeState::from_wire(&row.try_get::<String, _>("state")?).unwrap_or(MadeState::Draining),
                awake: row.try_get("awake")?,
                workstream: row.try_get("workstream")?,
                detail: row.try_get::<Option<String>, _>("problem")?.or(row.try_get("detail")?),
            };
            Ok((row.try_get("device_id")?, view))
        })
        .collect()
}

/// The devices made for the work of the run that holds this token.
pub async fn of_run(db: &PgPool, token: Option<&str>) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "select c.device_id from device_claims c join runs r on r.workstream_id = c.holder_id join leases l on l.run_id = r.id
          where c.holder_kind = 'workstream' and l.tool_token = $1 and l.status = 'active'",
    )
    .bind(token)
    .fetch_all(db)
    .await
}

/// The computer that opens vault items for this device: its host for a made one, itself otherwise.
pub async fn keeper(db: &PgPool, runtime_id: &str) -> sqlx::Result<String> {
    let host: Option<String> = sqlx::query_scalar("select made_by from made_devices where device_id = $1").bind(runtime_id).fetch_optional(db).await?;
    Ok(host.unwrap_or_else(|| runtime_id.to_owned()))
}

/// A job that only a device still to be made can take.
#[derive(Clone, Debug)]
pub struct Wanting {
    /// Its place in the queue; a smaller one is older.
    pub job: usize,
    pub workstream: String,
    /// The hosts that can make it, best first, and with what.
    pub hosts: Vec<(String, Driver)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Share {
    Make { host: String },
    /// This one gives way first.
    GivesWay { host: String, spare: Spare },
    Waits,
}

/// Who gets the room on each host: the oldest job first. What an older job waits for is owed to it, so no younger job makes
/// or takes a device on those hosts until it has its own. `queued` is the workstream of every waiting job, oldest first.
pub fn share_out(wanting: &[Wanting], rooms: &HashMap<String, Room>, queued: &[String]) -> (Vec<Share>, HashMap<String, usize>) {
    let mut taken = rooms.clone();
    let mut owed: HashMap<String, usize> = HashMap::new();
    let mut shares = Vec::new();
    for want in wanting {
        let open: Vec<(&String, Driver)> = want.hosts.iter().filter(|(host, _)| !owed.contains_key(host)).map(|(host, driver)| (host, *driver)).collect();
        let used = |host: &String| taken.get(host).map_or(0, |room| room.used);
        let free = open.iter().filter(|(host, driver)| taken.get(*host).is_none_or(|room| room.fits(*driver))).min_by_key(|(host, _)| used(host));
        if let Some((host, driver)) = free {
            shares.push(Share::Make { host: (*host).clone() });
            taken.entry((*host).clone()).or_default().count(Some(*driver), false);
            continue;
        }
        let older = |spare: &Spare| spare.workstreams.iter().any(|on| queued.iter().take(want.job).any(|waiting| waiting == on));
        let there: Vec<(&String, Driver, &Room)> = open.iter().filter_map(|(host, driver)| Some((*host, *driver, taken.get(*host)?))).collect();
        let leaving = there.iter().any(|(_, driver, room)| room.is_clearing(*driver));
        let spares = there.iter().flat_map(|(host, driver, room)| room.spare_for(*driver).map(move |spare| (*host, spare)));
        let oldest = spares.filter(|(_, spare)| !older(spare)).min_by(|(_, a), (_, b)| a.used_at.total_cmp(&b.used_at));
        shares.push(match oldest {
            Some((host, spare)) if !leaving => Share::GivesWay { host: host.clone(), spare: spare.clone() },
            _ => Share::Waits,
        });
        owed.extend(open.into_iter().map(|(host, _)| (host.clone(), want.job)));
    }
    (shares, owed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spare(id: &str, used_at: f64, workstream: &str) -> Spare {
        Spare { id: id.into(), used_at, driver: Some(Driver::Docker), workstreams: vec![workstream.into()] }
    }

    fn room(used: usize, leaving: usize, spare: Vec<Spare>) -> HashMap<String, Room> {
        HashMap::from([("rt_a".to_owned(), Room { used, leaving, spare, ..Room::default() })])
    }

    fn wants(job: usize) -> Wanting {
        Wanting { job, workstream: format!("ws_{job}"), hosts: vec![("rt_a".into(), Driver::Docker)] }
    }

    fn queued(count: usize) -> Vec<String> {
        (0..count).map(|job| format!("ws_{job}")).collect()
    }

    #[test]
    fn a_host_makes_three_and_counts_what_is_being_made_or_deleted() {
        let make = Share::Make { host: "rt_a".into() };
        let (shares, owed) = share_out(&[wants(0), wants(1)], &room(2, 0, Vec::new()), &queued(2));
        assert_eq!(shares, [make, Share::Waits]);
        assert_eq!(owed["rt_a"], 1);
        assert_eq!(share_out(&[wants(0)], &room(3, 1, Vec::new()), &queued(1)).0, [Share::Waits]);
    }

    #[test]
    fn the_one_unused_longest_gives_way_and_only_one_at_a_time() {
        let spares = || vec![spare("made_new", 20., "ws_x"), spare("made_old", 10., "ws_y")];
        let (shares, _) = share_out(&[wants(0), wants(1)], &room(3, 0, spares()), &queued(2));
        assert_eq!(shares, [Share::GivesWay { host: "rt_a".into(), spare: spare("made_old", 10., "ws_y") }, Share::Waits]);
        assert_eq!(share_out(&[wants(0)], &room(3, 1, spares()), &queued(1)).0, [Share::Waits], "room is on its way already");
    }

    #[test]
    fn a_device_an_older_job_waits_for_does_not_give_way() {
        let rooms = room(3, 0, vec![spare("made_a", 10., "ws_0")]);
        assert_eq!(share_out(&[wants(1)], &rooms, &queued(2)).0, [Share::Waits]);
        assert!(matches!(share_out(&[wants(0)], &room(3, 0, vec![spare("made_a", 10., "ws_1")]), &queued(2)).0[0], Share::GivesWay { .. }), "a younger job's does");
    }

    #[test]
    fn a_mac_has_two_macos_devices_and_only_one_of_them_makes_room_for_a_third() {
        let mac = |job: usize| Wanting { hosts: vec![("rt_a".into(), Driver::Tart)], ..wants(job) };
        let two = |leaving: usize, spare: Vec<Spare>| HashMap::from([("rt_a".to_owned(), Room { used: 2, leaving, made_with: HashMap::from([(Driver::Tart, (2, leaving))]), spare })]);
        let guest = Spare { driver: Some(Driver::Tart), ..spare("made_mac", 20., "ws_x") };
        let spares = vec![spare("made_box", 10., "ws_y"), guest.clone()];
        assert_eq!(share_out(&[wants(0)], &two(0, spares.clone()), &queued(1)).0, [Share::Make { host: "rt_a".into() }], "a container still fits");
        assert_eq!(share_out(&[mac(0)], &two(0, spares.clone()), &queued(1)).0, [Share::GivesWay { host: "rt_a".into(), spare: guest }]);
        assert_eq!(share_out(&[mac(0)], &two(1, spares), &queued(1)).0, [Share::Waits], "room is on its way already");
        assert_eq!(two(0, Vec::new())["rt_a"].full_of(Driver::Tart), "2 macOS virtual machines");
        let make = Share::Make { host: "rt_a".into() };
        assert_eq!(share_out(&[mac(0), mac(1), mac(2)], &HashMap::new(), &queued(3)).0, [make.clone(), make, Share::Waits]);
    }

    #[test]
    fn a_template_is_broken_when_its_device_lacks_what_it_promised() {
        let promised = |key: &str, value: &str| DeviceFactView { key: key.into(), value: value.into(), source: autopilot_contracts::devices::FactSource::Template, checked_at: String::new() };
        let has = |key: &str, value: &str| DeviceFact { key: key.into(), value: value.into() };
        let measured = [has("toolchain.node", "22.4.1"), has("os", "linux")];
        assert_eq!(broken_promise(&[promised("toolchain.node", "22"), promised("os", "linux"), promised("net.vpn", "true")], &measured), None);
        assert!(broken_promise(&[promised("toolchain.node", "24")], &measured).unwrap().contains("22.4.1"));
        assert!(broken_promise(&[promised("toolchain.rust", "true")], &measured).is_some());
    }
}
