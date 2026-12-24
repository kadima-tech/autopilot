use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::needs::{choose_phones, listed, parse_needs, Condition};
use autopilot_contracts::phones::{
    AccessState, AttachedDeviceView, DeviceTemplate, MadeDevice, PhoneAccess, PhoneExec, PhoneFile, PhoneOp, PhoneOrder, PhonePlatform, PhoneReport, PhoneState, PhonesHolds, MAX_MADE,
    PHONE_FILE_MISSING,
};
use autopilot_contracts::reach::FarPhone;
use autopilot_contracts::stream::StreamHintKind;
use futures_util::FutureExt as _;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Postgres, Row as _, Transaction};
use tokio::sync::Notify;

use crate::db::stored_json;
use crate::domain::device_files::DeviceFiles;
use crate::domain::ids::new_id;
use crate::domain::made_devices;
use crate::domain::phones::by_parent;
use crate::domain::placement::phone_wait;
use crate::domain::planning_actions::Planning;
use crate::domain::worker_hub::WorkerHub;
use crate::domain::workstream_lifecycle::{append, runtime_name};

/// How long a run keeps a phone that is away, and one that it told to restart.
const GRACE: &str = "3 minutes";
const REBOOT_GRACE: &str = "10 minutes";
/// How long a run keeps a phone it does not use while another run waits for it.
const IDLE: &str = "10 minutes";
/// A run that has not asked again for this long is no longer in line.
const PLACE_KEPT: &str = "5 minutes";
const ANSWER_WAIT: Duration = Duration::from_secs(40);
const ANSWER_TICK: Duration = Duration::from_millis(300);
const OPEN_TICK: Duration = Duration::from_secs(2);
const IDLE_TICK: Duration = Duration::from_secs(60);
const MAX_RECORD_SECONDS: i64 = 180;

/// What this process keeps in mind about phones; everything that must last is in the database.
#[derive(Default)]
pub struct Holds {
    wanted: Notify,
    /// Orders are read and sent one at a time, so a computer never hears an older one last.
    sending: tokio::sync::Mutex<()>,
    /// The last orders sent to each computer, and the connection they went over.
    sent: Mutex<HashMap<String, (u64, String)>>,
    pub files: DeviceFiles,
}

/// A run in line, with the phones it wants all at once.
struct Waiter {
    run_id: String,
    runtime_id: String,
    needs: Vec<Condition>,
}

/// A known phone, emulator or simulator, the computer it is on, and whether nobody has it.
struct Known {
    parent_id: String,
    phone: AttachedDeviceView,
    free: bool,
    /// When a run last gave it back, in seconds.
    used_at: f64,
}

impl Known {
    fn made(&self) -> bool {
        !self.phone.physical
    }

    fn removing(&self) -> bool {
        self.made() && self.phone.state == PhoneState::Removing
    }

    /// Whether it may be deleted to make room for another.
    fn spare(&self) -> bool {
        self.made() && self.free && matches!(self.phone.state, PhoneState::Ready | PhoneState::Attention)
    }
}

/// What a connected computer can make.
struct Maker {
    runtime_id: String,
    makes: Vec<DeviceTemplate>,
    /// How many it may have beside the containers made there.
    room: usize,
}

#[derive(Debug, PartialEq)]
enum Turn {
    /// It can have these phones now, by position.
    Takes(Vec<usize>),
    /// Its emulators or simulators are being made. `make` is still to be ordered, each on this computer, once those that give
    /// way are deleted.
    Makes { make: Vec<(String, DeviceTemplate)>, giving_way: Vec<usize> },
    /// Its phones are there, but one or more of these are taken.
    Waits(Vec<usize>),
    /// A phone it wants is not there, so it keeps nobody waiting.
    Away,
}

/// Apple's tools need the phone on the same computer.
fn within_reach(platform: PhonePlatform, parent_id: &str, runtime_id: &str) -> bool {
    platform == PhonePlatform::Android || parent_id == runtime_id
}

/// Something a run could get: a device by position, or a new one from a template.
#[derive(Clone)]
enum Choice<'a> {
    Known(usize),
    New(&'a str, &'a DeviceTemplate),
}

/// Who may take which phones, oldest run first. A run gets everything it wants at once or nothing, and a phone an older run
/// waits for is not given to a younger one. An emulator or simulator that is there comes before making one, and both come
/// before a real phone, which is left for a run that asks for `physical`. When a computer is full, the spare one unused longest
/// gives way; it is taken from then on, or a younger run could keep it from the older one for ever.
fn line(waiters: &[Waiter], known: &[Known], makers: &[Maker]) -> Vec<Turn> {
    let mut leaving: HashSet<usize> = (0..known.len()).filter(|ix| known[*ix].removing()).collect();
    let mut taken: HashSet<usize> = (0..known.len()).filter(|ix| !known[*ix].free).collect();
    let mut ordered: HashMap<String, usize> = HashMap::new();
    let turn = |waiter: &Waiter| {
        let needs: Vec<&Condition> = waiter.needs.iter().collect();
        let far = |parent_id: &str| parent_id != waiter.runtime_id;
        let coming = |ix: usize| known[ix].made() && known[ix].phone.state == PhoneState::Making;
        let there = (0..known.len()).filter(|ix| {
            let Known { parent_id, phone, .. } = &known[*ix];
            (phone.problem().is_none() || coming(*ix)) && within_reach(phone.platform, parent_id, &waiter.runtime_id)
        });
        let there: Vec<usize> = there.collect();

        let failed = |maker: &Maker, template: &DeviceTemplate| {
            known.iter().any(|one| one.made() && one.free && one.parent_id == maker.runtime_id && one.phone.state == PhoneState::Attention && one.phone.name == template.name)
        };
        let new = makers.iter().filter(|maker| makers.iter().all(|own| own.runtime_id != waiter.runtime_id || !far(&maker.runtime_id) || own.makes.is_empty()));
        let new = new.flat_map(|maker| maker.makes.iter().filter(move |template| !failed(maker, template)).map(move |template| (maker.runtime_id.as_str(), template)));
        let new: Vec<(&str, &DeviceTemplate)> = new.filter(|(on, template)| within_reach(template.platform, on, &waiter.runtime_id)).collect();

        let choose = |held: bool, making: bool| {
            let mut among: Vec<(bool, u8, Choice<'_>)> = Vec::new();
            for ix in there.iter().copied().filter(|ix| held || !taken.contains(ix)) {
                let rank = if known[ix].phone.physical { 3 } else { u8::from(coming(ix)) };
                among.push((far(&known[ix].parent_id), rank, Choice::Known(ix)));
            }
            if making {
                among.extend(new.iter().flat_map(|(on, template)| std::iter::repeat_n((far(on), 2, Choice::New(on, template)), needs.len())));
            }
            among.sort_by_key(|(far, rank, _)| (*far, *rank));
            let view = |(_, _, choice): &(bool, u8, Choice<'_>)| match choice {
                Choice::Known(ix) => known[*ix].phone.clone(),
                Choice::New(_, template) => template.made(),
            };
            let views: Vec<AttachedDeviceView> = among.iter().map(view).collect();
            choose_phones(&needs, &views.iter().collect::<Vec<_>>()).map(|chosen| chosen.into_iter().map(|at| among[at].2.clone()).collect::<Vec<Choice<'_>>>())
        };
        let split = |chosen: Vec<Choice<'_>>| {
            let (mut have, mut make) = (Vec::new(), Vec::new());
            for choice in chosen {
                match choice {
                    Choice::Known(ix) => have.push(ix),
                    Choice::New(on, template) => make.push((on.to_owned(), template.clone())),
                }
            }
            (have, make)
        };
        let kept = |on: &str| {
            let on = on.to_owned();
            (0..known.len()).filter(|ix| known[*ix].made() && known[*ix].parent_id == on && !leaving.contains(ix)).collect::<Vec<usize>>()
        };
        let on_order = |on: &str, make: &[(String, DeviceTemplate)]| ordered.get(on).copied().unwrap_or(0) + make.iter().filter(|(computer, _)| computer == on).count();
        let spare = |ix: &usize, have: &[usize]| known[*ix].spare() && !taken.contains(ix) && !have.contains(ix);
        let most = |on: &str| makers.iter().find(|maker| maker.runtime_id == on).map_or(MAX_MADE, |maker| maker.room);
        let room = |have: &[usize], make: &[(String, DeviceTemplate)]| make.iter().all(|(on, _)| kept(on).iter().filter(|ix| !spare(ix, have)).count() + on_order(on, make) <= most(on));
        let oldest_out = |have: &[usize], make: &[(String, DeviceTemplate)]| {
            let computers: BTreeSet<&str> = make.iter().map(|(on, _)| on.as_str()).collect();
            let each = computers.into_iter().flat_map(|on| {
                let all = kept(on);
                let mut spare: Vec<usize> = all.iter().copied().filter(|ix| spare(ix, have)).collect();
                spare.sort_by(|a, b| known[*a].used_at.total_cmp(&known[*b].used_at));
                spare.truncate((all.len() + on_order(on, make)).saturating_sub(most(on)));
                spare
            });
            each.collect::<Vec<usize>>()
        };
        let possible = choose(false, true).map(split).filter(|(have, make)| room(have, make)).or_else(|| choose(false, false).map(split));
        if let Some((have, make)) = possible {
            let waits = !make.is_empty() || have.iter().any(|ix| coming(*ix));
            let giving_way = oldest_out(&have, &make);
            leaving.extend(&giving_way);
            taken.extend(have.iter().chain(&giving_way));
            for (on, _) in &make {
                *ordered.entry(on.clone()).or_default() += 1;
            }
            return if waits { Turn::Makes { make, giving_way } } else { Turn::Takes(have) };
        }
        let Some((_, room_for)) = choose(true, true).map(split) else { return Turn::Away };
        for (on, _) in room_for {
            *ordered.entry(on).or_default() += 1;
        }
        let fits = |ix: &usize| needs.iter().any(|need| need.describes(&known[*ix].phone));
        let mut wanted: Vec<usize> = there.iter().copied().filter(fits).collect();
        for (on, _) in new.iter().filter(|(_, template)| needs.iter().any(|need| need.describes(&template.made()))) {
            let full = (0..known.len()).filter(|ix| known[*ix].made() && known[*ix].parent_id == **on && !known[*ix].free && !wanted.contains(ix));
            let full: Vec<usize> = full.collect();
            wanted.extend(full);
        }
        taken.extend(&wanted);
        Turn::Waits(wanted)
    };
    waiters.iter().map(turn).collect()
}

fn conditions(needs: &Value) -> Vec<Condition> {
    let needs: Vec<String> = serde_json::from_value(stored_json(needs)).unwrap_or_default();
    parse_needs(needs.iter().map(String::as_str)).unwrap_or_default()
}

fn phones_among(needs: &[Condition]) -> Vec<Condition> {
    needs.iter().filter(|need| need.platform().is_some()).cloned().collect()
}

/// Every decision about who has which phone is taken one at a time.
pub(crate) async fn alone(db: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut tx = db.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('device_holds', 0))").execute(&mut *tx).await?;
    Ok(tx)
}

const PRESENT: &str = "d.state <> 'absent' and rt.status = 'online'";

/// Something a run is told because it lost a phone while it still works.
struct Lost {
    workstream_id: String,
    run_id: String,
    message: String,
}

/// Ends every hold and claim whose lease, switch, permission or phone is gone, before anything is decided. A hold ends as
/// `closing`: only the worker's word frees the phone.
async fn settle(tx: &mut PgConnection) -> sqlx::Result<Vec<Lost>> {
    for ended in [
        "delete from device_holds h where h.state = 'claimed' and not exists (select 1 from env_switches s where s.id = h.switch_id and s.status in ('preparing', 'ready'))",
        "update device_holds h set state = 'closing' where h.state = 'held' and not exists (select 1 from leases l where l.id = h.lease_id and l.status = 'active')",
        &format!(
            "delete from device_waits w where not exists (select 1 from leases l where l.id = w.lease_id and l.status = 'active')
                or case when w.switch_id is null then w.asked_at < now() - interval '{PLACE_KEPT}'
                        else not exists (select 1 from env_switches s where s.id = w.switch_id and s.status in ('preparing', 'ready')) end"
        ),
        &format!(
            "update device_holds h set absent_since = case when {PRESENT} then null else coalesce(h.absent_since, now()) end
               from attached_devices d join runtimes rt on rt.id = d.parent_id
              where d.id = h.device_id and (h.absent_since is null) <> ({PRESENT})"
        ),
    ] {
        sqlx::query(ended).execute(&mut *tx).await?;
    }
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(&format!(
        "with ending as (
           select h.id, d.name,
                  case when d.allowed <> 'yes' then 'you no longer let agents use it'
                       when d.template is not null and d.state = 'attention' and h.opened_at is null then lower(left(d.attention, 1)) || rtrim(substr(d.attention, 2), '.')
                       when h.absent_since < now() - case when h.rebooting then interval '{REBOOT_GRACE}' else interval '{GRACE}' end then 'it has been away for too long'
                       when h.absent_since is null and d.platform = 'ios' and d.parent_id <> l.runtime_id then 'it is connected to another computer now' end as why
             from device_holds h join attached_devices d on d.id = h.device_id join leases l on l.id = h.lease_id where h.state = 'held')
         update device_holds h set state = 'closing' from ending e, runs r
          where e.id = h.id and e.why is not null and r.id = h.run_id
         returning r.workstream_id, h.run_id, e.name, e.why"
    ))
    .fetch_all(&mut *tx)
    .await?;
    Ok(rows.into_iter().map(|(workstream_id, run_id, name, why)| Lost { workstream_id, run_id, message: format!("Gave {name} back: {why}") }).collect())
}

async fn tell(db: &PgPool, lost: Vec<Lost>) -> Result<()> {
    for Lost { workstream_id, run_id, message } in lost {
        append(db, &workstream_id, &[("run.progress", json!({ "runId": run_id, "message": message }))], "system").await?;
    }
    Ok(())
}

async fn known(tx: &mut PgConnection) -> sqlx::Result<Vec<Known>> {
    let taken: HashSet<String> = sqlx::query_scalar("select device_id from device_holds").fetch_all(&mut *tx).await?.into_iter().collect();
    let used: HashMap<String, f64> = sqlx::query_as("select id, extract(epoch from used_at)::float8 from attached_devices").fetch_all(&mut *tx).await?.into_iter().collect();
    let phones = by_parent(tx).await?;
    let mut known: Vec<Known> =
        phones.into_iter().flat_map(|(parent_id, phones)| phones.into_iter().map(move |phone| (parent_id.clone(), phone))).map(|(parent_id, phone)| Known { free: !taken.contains(&phone.id), used_at: used.get(&phone.id).copied().unwrap_or_default(), parent_id, phone }).collect();
    known.sort_by(|a, b| a.phone.id.cmp(&b.phone.id));
    Ok(known)
}

async fn waiters(tx: &mut PgConnection) -> sqlx::Result<Vec<Waiter>> {
    let rows: Vec<(String, String, Value)> = sqlx::query_as("select run_id, runtime_id, needs from device_waits order by created_at, run_id").fetch_all(tx).await?;
    Ok(rows.into_iter().map(|(run_id, runtime_id, needs)| Waiter { run_id, runtime_id, needs: conditions(&needs) }).collect())
}

/// Puts a run in line, or keeps its place while it asks for the same phones.
async fn queue(tx: &mut PgConnection, run_id: &str, lease_id: &str, switch_id: Option<&str>, runtime_id: &str, needs: &[Condition]) -> sqlx::Result<()> {
    sqlx::query(
        "insert into device_waits as w (run_id, lease_id, switch_id, runtime_id, needs) values ($1, $2, $3, $4, $5)
         on conflict (run_id) do update set lease_id = $2, switch_id = $3, runtime_id = $4, needs = $5, asked_at = now(),
            created_at = case when w.needs = $5 and w.runtime_id = $4 then w.created_at else now() end",
    )
    .bind(run_id)
    .bind(lease_id)
    .bind(switch_id)
    .bind(runtime_id)
    .bind(json!(needs.iter().map(Condition::to_string).collect::<Vec<_>>()))
    .execute(tx)
    .await
    .map(drop)
}

async fn leave_line(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from device_waits where run_id = $1").bind(run_id).execute(tx).await.map(drop)
}

async fn makers(tx: &mut PgConnection) -> sqlx::Result<Vec<Maker>> {
    let rows: Vec<(String, Value)> =
        sqlx::query_as(
            "select rt.id, coalesce(m.makes, h.makes) from runtimes rt join hosts h on h.id = rt.host_id left join made_devices m on m.device_id = rt.id
              where rt.status = 'online' and rt.removed_at is null and coalesce(m.makes, h.makes) <> '[]'::jsonb order by rt.id",
        )
            .fetch_all(&mut *tx)
            .await?;
    let beside = made_devices::beside_phones(tx).await?;
    let maker = |(runtime_id, makes): (String, Value)| Maker { room: MAX_MADE.saturating_sub(beside.get(&runtime_id).copied().unwrap_or(0)), makes: serde_json::from_value(stored_json(&makes)).unwrap_or_default(), runtime_id };
    Ok(rows.into_iter().map(maker).collect())
}

/// The turn of every run in line, with every phone as it is now. Orders what is still to be made, and what gives way for it.
async fn turns(tx: &mut PgConnection) -> sqlx::Result<(Vec<(String, Turn)>, Vec<Known>)> {
    let (known, waiters, makers) = (known(&mut *tx).await?, waiters(&mut *tx).await?, makers(&mut *tx).await?);
    let turns = line(&waiters, &known, &makers);
    let mut changed = false;
    for (waiter, turn) in waiters.iter().zip(&turns) {
        let Turn::Makes { make, giving_way } = turn else {
            let could = |maker: &&Maker| maker.room < MAX_MADE && maker.makes.iter().any(|template| waiter.needs.iter().any(|need| need.describes(&template.made())));
            if let (Turn::Waits(_), Some(maker)) = (turn, makers.iter().find(could)) {
                made_devices::make_room_for_phone(tx, &maker.runtime_id).await?;
            }
            continue;
        };
        for ix in giving_way {
            changed = true;
            sqlx::query("update attached_devices set state = 'removing', attention = null where id = $1").bind(&known[*ix].phone.id).execute(&mut *tx).await?;
        }
        for (on, template) in make {
            let there: i64 = sqlx::query_scalar("select count(*) from attached_devices where parent_id = $1 and template is not null").bind(on).fetch_one(&mut *tx).await?;
            if there < makers.iter().find(|maker| maker.runtime_id == *on).map_or(MAX_MADE, |maker| maker.room) as i64 {
                changed = true;
                order(tx, on, template).await?;
            }
        }
    }
    if changed {
        crate::stream::publish_hint(tx, StreamHintKind::Runtime).await?;
    }
    Ok((waiters.into_iter().map(|waiter| waiter.run_id).zip(turns).collect(), known))
}

/// Writes an emulator or simulator down before its computer is told to make it, so one that is finished late is still known.
async fn order(tx: &mut PgConnection, runtime_id: &str, template: &DeviceTemplate) -> sqlx::Result<()> {
    let id = new_id("phone");
    sqlx::query(
        "insert into attached_devices (id, parent_id, platform, physical, hardware_id, name, allowed, state, template) values ($1, $2, $3, false, $4, $5, 'yes', 'making', $6)",
    )
    .bind(&id)
    .bind(runtime_id)
    .bind(template.platform.as_str())
    .bind(new_id("ap").replace('_', "-"))
    .bind(&template.name)
    .bind(sqlx::types::Json(template))
    .execute(&mut *tx)
    .await?;
    crate::domain::devices::record_facts(tx, &id, &template.facts).await.map(drop)
}

async fn turn_of(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<(Turn, Vec<Known>)> {
    let (turns, known) = turns(tx).await?;
    Ok((turns.into_iter().find(|(id, _)| id == run_id).map_or(Turn::Away, |(_, turn)| turn), known))
}

async fn take(tx: &mut PgConnection, known: &[Known], chosen: &[usize], run_id: &str, lease_id: &str, switch_id: Option<&str>) -> sqlx::Result<()> {
    for ix in chosen {
        sqlx::query("insert into device_holds (id, device_id, run_id, lease_id, switch_id, state) values ($1, $2, $3, $4, $5, $6)")
            .bind(new_id("hold"))
            .bind(&known[*ix].phone.id)
            .bind(run_id)
            .bind(lease_id)
            .bind(switch_id)
            .bind(if switch_id.is_some() { "claimed" } else { "held" })
            .execute(&mut *tx)
            .await?;
    }
    leave_line(&mut *tx, run_id).await?;
    crate::stream::publish_hint(tx, StreamHintKind::Runtime).await
}

fn taken_by(known: &[Known], wanted: &[usize]) -> String {
    let each = wanted.iter().map(|ix| &known[*ix]).filter(|known| !known.free).map(|known| match &known.phone.holder {
        Some(holder) if !holder.title.is_empty() => format!("{} is in use by \"{}\"", known.phone.name, holder.title),
        _ => format!("{} is being cleaned up after another run", known.phone.name),
    });
    let each: Vec<String> = each.collect();
    if each.is_empty() { "Another run is ahead in line".into() } else { listed(&each) }
}

pub(crate) struct Caller {
    pub lease_id: String,
    pub run_id: String,
    pub runtime_id: String,
    needs: Value,
}

pub(crate) async fn caller(db: &PgPool, token: &str) -> sqlx::Result<Option<Caller>> {
    let row: Option<(String, String, String, Value)> = sqlx::query_as(
        "select l.id, l.run_id, l.runtime_id, r.needs from leases l join runs r on r.id = l.run_id
          where l.tool_token = $1 and l.status = 'active' and l.expires_at > now() and r.status in ('leased', 'running')",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(lease_id, run_id, runtime_id, needs)| Caller { lease_id, run_id, runtime_id, needs }))
}

const MAKING: &str = "An emulator or simulator is being made for it, which takes a few minutes the first time.";
pub(crate) const NO_LEASE: &str = "This run no longer holds its computer.";

struct Held {
    id: String,
    /// What `adb` and `simctl` call a running emulator or simulator.
    address: Option<String>,
    device_id: String,
    parent_id: String,
    hardware_id: String,
    opened: bool,
}

impl Held {
    fn serial(&self) -> &str {
        self.address.as_deref().unwrap_or(&self.hardware_id)
    }
}

async fn held(tx: &mut PgConnection, lease_id: &str) -> sqlx::Result<Vec<Held>> {
    let rows = sqlx::query(
        "select h.id, h.device_id, d.parent_id, d.hardware_id, d.address, h.opened_at is not null as opened
           from device_holds h join attached_devices d on d.id = h.device_id where h.lease_id = $1 and h.state = 'held' order by h.created_at, h.id",
    )
    .bind(lease_id)
    .fetch_all(tx)
    .await?;
    rows.iter()
        .map(|row| Ok(Held { id: row.try_get("id")?, address: row.try_get("address")?, device_id: row.try_get("device_id")?, parent_id: row.try_get("parent_id")?, hardware_id: row.try_get("hardware_id")?, opened: row.try_get("opened")? }))
        .collect()
}

/// The phones the run asks for: what it says, or else what its work was said to need.
fn wanted(caller: &Caller, needs: Option<&str>) -> Result<Vec<Condition>, String> {
    let wanted = match needs {
        Some(needs) => parse_needs([needs])?,
        None => {
            let stored: Vec<autopilot_contracts::needs::Need> = serde_json::from_value(stored_json(&caller.needs)).unwrap_or_default();
            phones_among(&stored.iter().filter_map(|need| need.condition()).collect::<Vec<_>>())
        }
    };
    if wanted.is_empty() {
        return Err("Say which phone with needs, such as android-device or ios>=18.".into());
    }
    match wanted.iter().find(|need| need.platform().is_none()) {
        Some(other) => Err(format!("{} is not about a phone. Name the phone first, such as android-device or ios>=18,physical.", other.short())),
        None => Ok(wanted),
    }
}

/// Gives the run the phones it asks for, or its place in line. Answers `waiting` after a short while.
pub async fn attach(p: &Planning<'_>, token: &str, needs: Option<&str>) -> Result<Result<Value, String>> {
    let db = p.db();
    let Some(caller) = caller(db, token).await? else { return Ok(Err(NO_LEASE.into())) };
    let wanted = match wanted(&caller, needs) {
        Ok(wanted) => wanted,
        Err(problem) => return Ok(Err(problem)),
    };
    let until = tokio::time::Instant::now() + ANSWER_WAIT;
    loop {
        let mut tx = alone(db).await?;
        let lost = settle(&mut tx).await?;
        let mine = held(&mut tx, &caller.lease_id).await?;
        let mut waiting = "It is starting.".to_owned();
        if mine.is_empty() {
            let live: bool = sqlx::query_scalar("select exists (select 1 from leases where id = $1 and status = 'active')").bind(&caller.lease_id).fetch_one(&mut *tx).await?;
            let moving: bool = sqlx::query_scalar("select exists (select 1 from env_switches where run_id = $1 and status in ('preparing', 'ready'))").bind(&caller.run_id).fetch_one(&mut *tx).await?;
            if !live || moving {
                return Ok(Err(if live { "This run is moving to another computer; attach the phone there." } else { NO_LEASE }.into()));
            }
            queue(&mut tx, &caller.run_id, &caller.lease_id, None, &caller.runtime_id, &wanted).await?;
            match turn_of(&mut tx, &caller.run_id).await? {
                (Turn::Takes(chosen), known) => take(&mut tx, &known, &chosen, &caller.run_id, &caller.lease_id, None).await?,
                (Turn::Waits(there), known) => waiting = format!("{}. This run is in line.", taken_by(&known, &there)),
                (Turn::Makes { .. }, _) => waiting = MAKING.into(),
                (Turn::Away, known) => {
                    leave_line(&mut tx, &caller.run_id).await?;
                    tx.commit().await?;
                    tell(db, lost).await?;
                    return Ok(Err(not_there(db, &caller, &wanted, &known).await?));
                }
            }
        }
        let known = if mine.is_empty() { Vec::new() } else { known(&mut tx).await? };
        tx.commit().await?;
        tell(db, lost).await?;
        p.hub.holds.wanted.notify_one();
        if !mine.is_empty() {
            let phones: Vec<(&Held, &AttachedDeviceView)> =
                mine.iter().filter_map(|held| known.iter().find(|known| known.phone.id == held.device_id).map(|known| (held, &known.phone))).collect();
            if choose_phones(&wanted.iter().collect::<Vec<_>>(), &phones.iter().map(|(_, phone)| *phone).collect::<Vec<_>>()).is_none() {
                let names: Vec<String> = phones.iter().map(|(_, phone)| phone.title()).collect();
                return Ok(Err(format!("This run has {} now. Give it back first with `autopilot device detach`, or ask for every phone you need at once.", listed(&names))));
            }
            if mine.iter().all(|held| held.opened) {
                return attached(p.hub, &caller, &phones).await.map(Ok);
            }
        }
        if tokio::time::Instant::now() >= until {
            let message = format!("{waiting} Run the same command again to wait for it; you can keep working meanwhile.");
            return Ok(Ok(json!({ "status": "waiting", "message": message })));
        }
        tokio::time::sleep(ANSWER_TICK).await;
    }
}

/// Why no phone will do from where the run is, and what would help.
async fn not_there(db: &PgPool, caller: &Caller, wanted: &[Condition], known: &[Known]) -> Result<String> {
    let mut names: HashMap<&str, String> = HashMap::new();
    for one in known {
        if !names.contains_key(one.parent_id.as_str()) {
            names.insert(&one.parent_id, runtime_name(db, &one.parent_id).await?);
        }
    }
    let all: Vec<(&str, &AttachedDeviceView)> = known.iter().map(|one| (names[one.parent_id.as_str()].as_str(), &one.phone)).collect();
    if let Some(waiting) = phone_wait(wanted, &all) {
        return Ok(format!("{waiting} The user sees this in Autopilot too."));
    }
    let far = known.iter().find(|one| one.phone.problem().is_none() && !within_reach(one.phone.platform, &one.parent_id, &caller.runtime_id) && wanted.iter().any(|need| need.describes(&one.phone)));
    Ok(match far {
        Some(far) => format!(
            "{} is connected to {}, and an iPhone or iPad can only be used from there. `autopilot env switch --needs {} --why \"…\"` moves this run.",
            far.phone.title(),
            names[far.parent_id.as_str()],
            wanted.iter().map(Condition::short).collect::<Vec<_>>().join(","),
        ),
        None => format!("There are not enough phones connected for {}.", listed(&wanted.iter().map(Condition::words).collect::<Vec<_>>())),
    })
}

/// Whether plain `adb` in a run reaches phones on another computer. Its own computer is told about them before the run is.
async fn far_adb(hub: &WorkerHub, caller: &Caller, phones: &[(&Held, &AttachedDeviceView)]) -> Result<bool> {
    let far = phones.iter().filter(|(held, phone)| phone.platform == PhonePlatform::Android && held.parent_id != caller.runtime_id).map(|(held, _)| held.parent_id.as_str());
    let far: Vec<&str> = far.collect();
    let adb: bool = sqlx::query_scalar("select exists (select 1 from device_facts where device_id = $1 and key = 'toolchain.android-sdk')").bind(&caller.runtime_id).fetch_one(hub.pool()).await?;
    let reaches = !far.is_empty() && adb && hub.reaches(&caller.runtime_id) && far.iter().all(|parent| hub.reaches(parent));
    if let Some((conn, ..)) = hub.leasing_connections().into_iter().find(|(_, runtime_id, ..)| reaches && *runtime_id == caller.runtime_id) {
        send_orders(hub, &caller.runtime_id, conn, false).await?;
    }
    Ok(reaches)
}

async fn attached(hub: &WorkerHub, caller: &Caller, phones: &[(&Held, &AttachedDeviceView)]) -> Result<Value> {
    let (db, far_adb) = (hub.pool(), far_adb(hub, caller, phones).await?);
    let (mut devices, mut lines) = (Vec::new(), Vec::new());
    for (held, phone) in phones {
        let here = held.parent_id == caller.runtime_id;
        let computer = runtime_name(db, &held.parent_id).await?;
        // `adb` here knows a phone on another computer by the name no other device has.
        let serial = if here { held.serial() } else { &held.hardware_id };
        devices.push(json!({ "id": phone.id, "name": phone.name, "platform": phone.platform, "kind": phone.kind(), "serial": serial, "computer": computer, "here": here }));
        let how = match (phone.platform, here) {
            (PhonePlatform::Android, true) => format!("`adb` in this run reaches it and no other phone (serial {serial})."),
            (PhonePlatform::Android, false) if far_adb => format!(
                "It is connected to {computer}; `adb` in this run reaches it over the network (serial {serial}), so installs are slower. Ports that `adb forward` and `adb reverse` open are on this computer, as always."
            ),
            (PhonePlatform::Android, false) => format!("It is connected to {computer}, so `adb` here does not reach it; use the commands below."),
            (PhonePlatform::Ios, _) if phone.physical => format!("Pass its UDID to `xcrun devicectl` and `xcodebuild`: {serial}. Other phones on this computer are not yours to use."),
            (PhonePlatform::Ios, _) => format!("Pass its UDID to `xcrun simctl` and `xcodebuild -destination id=…`: {serial}. Leave the other simulators on this computer alone."),
        };
        let attention = phone.attention.as_ref().map(|attention| format!(" It needs the user first: {attention}")).unwrap_or_default();
        lines.push(format!("{} is yours. {how}{attention}", phone.title()));
    }
    lines.push(
        "`autopilot device install <file>`, `launch <app>`, `ui`, `tap <x> <y>`, `type <text>`, `screenshot`, `record --for 20s` and `logs` work on it. Give it back with `autopilot device detach` when you no longer need it; what this run installed is then removed."
            .into(),
    );
    Ok(json!({ "status": "attached", "devices": devices, "message": lines.join("\n") }))
}

/// Ends the run's holds and its place in line.
pub async fn let_go(hub: &WorkerHub, lease_id: &str) -> Result<Vec<String>> {
    let db = hub.pool();
    let mut tx = alone(db).await?;
    let lost = settle(&mut tx).await?;
    sqlx::query("delete from device_waits where lease_id = $1").bind(lease_id).execute(&mut *tx).await?;
    let names: Vec<String> = sqlx::query_scalar("update device_holds h set state = 'closing' from attached_devices d where d.id = h.device_id and h.lease_id = $1 and h.state = 'held' returning d.name")
        .bind(lease_id)
        .fetch_all(&mut *tx)
        .await?;
    if !names.is_empty() {
        crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
    }
    tx.commit().await?;
    tell(db, lost).await?;
    hub.holds.wanted.notify_one();
    Ok(names)
}

pub async fn detach(p: &Planning<'_>, token: &str) -> Result<Result<Value, String>> {
    let Some(caller) = caller(p.db(), token).await? else { return Ok(Err(NO_LEASE.into())) };
    let names = let_go(p.hub, &caller.lease_id).await?;
    let message = if names.is_empty() { "This run has no phone.".into() } else { format!("Gave {} back. The apps this run installed are being removed.", listed(&names)) };
    Ok(Ok(json!({ "message": message })))
}

/// Keeps the phones a run needs for the time it has moved. Gives what it still waits for.
pub async fn claim(hub: &WorkerHub, switch_id: &str, run_id: &str, lease_id: &str, to: &str, needs: &[Condition]) -> Result<Option<String>> {
    let wanted = phones_among(needs);
    if wanted.is_empty() {
        return Ok(None);
    }
    let db = hub.pool();
    let mut tx = alone(db).await?;
    let lost = settle(&mut tx).await?;
    let claimed: bool = sqlx::query_scalar("select exists (select 1 from device_holds where switch_id = $1 and state = 'claimed')").bind(switch_id).fetch_one(&mut *tx).await?;
    let open: bool = sqlx::query_scalar("select exists (select 1 from env_switches where id = $1 and status = 'preparing')").bind(switch_id).fetch_one(&mut *tx).await?;
    let waits = if claimed || !open {
        None
    } else {
        queue(&mut tx, run_id, lease_id, Some(switch_id), to, &wanted).await?;
        match turn_of(&mut tx, run_id).await? {
            (Turn::Takes(chosen), known) => {
                take(&mut tx, &known, &chosen, run_id, lease_id, Some(switch_id)).await?;
                None
            }
            (Turn::Waits(there), known) => Some(format!("Waiting for a phone: {}.", taken_by(&known, &there))),
            (Turn::Makes { .. }, _) => Some(MAKING.into()),
            (Turn::Away, _) => Some(format!("Waiting for {} to be connected and ready.", listed(&wanted.iter().map(Condition::words).collect::<Vec<_>>()))),
        }
    };
    tx.commit().await?;
    tell(db, lost).await?;
    Ok(waits)
}

/// Gives the claims of a switch to the lease it opens, in the transaction that opens it. False when a phone it was made for
/// is no longer there, so the run must stay.
pub async fn arrive(tx: &mut PgConnection, switch_id: &str, lease_id: &str, to: &str, needs: &Value) -> sqlx::Result<bool> {
    let needs: Vec<autopilot_contracts::needs::Need> = serde_json::from_value(stored_json(needs)).unwrap_or_default();
    let musts = needs.iter().filter(|need| need.strength == autopilot_contracts::needs::NeedStrength::Must).filter_map(|need| need.condition());
    let wanted = phones_among(&musts.collect::<Vec<_>>()).len() as u64;
    let kept = sqlx::query(&format!(
        "update device_holds h set state = 'held', lease_id = $2, switch_id = null, opened_at = null, used_at = now()
           from attached_devices d join runtimes rt on rt.id = d.parent_id
          where d.id = h.device_id and h.switch_id = $1 and h.state = 'claimed' and d.allowed = 'yes' and {PRESENT} and (d.platform = 'android' or d.parent_id = $3)"
    ))
    .bind(switch_id)
    .bind(lease_id)
    .bind(to)
    .execute(tx)
    .await?
    .rows_affected();
    Ok(kept >= wanted)
}

/// The names of the phones a switch keeps for its run.
pub async fn claimed(db: &PgPool, switch_id: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("select d.name from device_holds h join attached_devices d on d.id = h.device_id where h.switch_id = $1 and h.state = 'claimed' order by d.name").bind(switch_id).fetch_all(db).await
}

/// Every hold on a computer's phones, also on one that is away for a moment: a hold left out is over.
async fn orders(tx: &mut PgConnection, hub: &WorkerHub, runtime_id: &str) -> sqlx::Result<PhonesHolds> {
    let rows = sqlx::query(
        "select h.id, d.platform, d.hardware_id, h.lease_id, h.state = 'held' as open, h.installed
           from device_holds h join attached_devices d on d.id = h.device_id
          where d.parent_id = $1 and h.state <> 'claimed' order by h.id",
    )
    .bind(runtime_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut holds = Vec::new();
    for row in rows {
        let Some(platform) = PhonePlatform::from_wire(&row.try_get::<String, _>("platform")?) else { continue };
        holds.push(PhoneOrder {
            hold_id: row.try_get("id")?,
            platform,
            hardware_id: row.try_get("hardware_id")?,
            lease_id: row.try_get("lease_id")?,
            open: row.try_get("open")?,
            installed: serde_json::from_value(stored_json(&row.try_get("installed")?)).unwrap_or_default(),
        });
    }
    let made: Vec<(String, Value)> =
        sqlx::query_as("select hardware_id, template from attached_devices where parent_id = $1 and template is not null and state <> 'removing' order by created_at, id").bind(runtime_id).fetch_all(&mut *tx).await?;
    let made = made.into_iter().filter_map(|(name, template)| Some(MadeDevice { name, template: serde_json::from_value(stored_json(&template)).ok()? }));
    let made = made.collect();
    let far = if hub.reaches(runtime_id) { far_phones(tx, runtime_id).await? } else { Vec::new() };
    Ok(PhonesHolds { holds, made: Some(made), far: far.into_iter().filter(|phone| !hub.lacks_reach(&phone.device_id)).collect() })
}

/// The Android phones on other computers that runs here can use now.
async fn far_phones(tx: &mut PgConnection, runtime_id: &str) -> sqlx::Result<Vec<FarPhone>> {
    let rows: Vec<(String, String, Option<String>, String, String)> = sqlx::query_as(
        "select h.lease_id, d.hardware_id, d.address, d.parent_id, coalesce(rt.name, '')
           from device_holds h join attached_devices d on d.id = h.device_id join leases l on l.id = h.lease_id join runtimes rt on rt.id = d.parent_id
          where l.runtime_id = $1 and d.parent_id <> $1 and d.platform = 'android' and h.state = 'held' and h.opened_at is not null order by h.id",
    )
    .bind(runtime_id)
    .fetch_all(tx)
    .await?;
    let phone = |(lease_id, hardware_id, address, device_id, computer): (String, String, Option<String>, String, String)| FarPhone {
        address: address.unwrap_or_else(|| hardware_id.clone()),
        lease_id,
        hardware_id,
        device_id,
        computer,
    };
    Ok(rows.into_iter().map(phone).collect())
}

/// Tells a connected computer what it has to do with its phones; `again` also when it was told the same before.
async fn send_orders(hub: &WorkerHub, runtime_id: &str, conn: u64, again: bool) -> Result<()> {
    let _sending = hub.holds.sending.lock().await;
    let holds = orders(&mut *hub.pool().acquire().await?, hub, runtime_id).await?;
    let mut message = serde_json::to_value(holds)?;
    message["type"] = json!("phones.holds");
    let text = message.to_string();
    let told = hub.holds.sent.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(runtime_id.to_owned(), (conn, text.clone()));
    if again || told != Some((conn, text.clone())) {
        hub.send_text(conn, text);
    }
    Ok(())
}

/// Takes a worker's word about the holds on its phones.
async fn note_access(tx: &mut PgConnection, runtime_id: &str, hardware_id: &str, access: &PhoneAccess) -> sqlx::Result<Option<Lost>> {
    let row: Option<(String, Value, String, String, Option<String>)> = sqlx::query_as(
        "select h.state, h.installed, h.run_id, d.name, r.workstream_id from device_holds h join attached_devices d on d.id = h.device_id left join runs r on r.id = h.run_id
          where h.id = $1 and d.parent_id = $2 and d.hardware_id = $3",
    )
    .bind(&access.hold_id)
    .bind(runtime_id)
    .bind(hardware_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((state, installed, run_id, name, workstream_id)) = row else { return Ok(None) };
    let ending = matches!(state.as_str(), "closing" | "cleaning");
    if access.state == AccessState::Cleaned && ending {
        sqlx::query("with gone as (delete from device_holds where id = $1 returning device_id) update attached_devices set used_at = now() where id in (select device_id from gone)")
            .bind(&access.hold_id)
            .execute(&mut *tx)
            .await?;
        crate::stream::publish_hint(tx, StreamHintKind::Runtime).await?;
        let left = (!access.updated.is_empty()).then(|| format!("{} had {} before this run replaced it, so it was left there", name, listed(&access.updated)));
        return Ok(left.zip(workstream_id).map(|(message, workstream_id)| Lost { workstream_id, run_id, message }));
    }
    let mut apps: BTreeSet<String> = serde_json::from_value(stored_json(&installed)).unwrap_or_default();
    apps.extend(access.installed.iter().cloned());
    sqlx::query(
        "update device_holds set installed = $2, rebooting = $3, failures = $4, problem = $5,
                state = case when state = 'closing' and $6 then 'cleaning' else state end,
                opened_at = case when $7 then coalesce(opened_at, now()) else opened_at end,
                used_at = case when $7 then greatest(used_at, now() - make_interval(secs => $8)) else used_at end
          where id = $1",
    )
    .bind(&access.hold_id)
    .bind(json!(apps))
    .bind(access.rebooting)
    .bind(access.failures as i32)
    .bind(&access.problem)
    .bind(access.state == AccessState::Closed)
    .bind(access.state == AccessState::Open)
    .bind(access.idle_seconds.max(0) as f64)
    .execute(tx)
    .await?;
    Ok(None)
}

/// Forgets the emulators and simulators that are no longer on their computer: the server asked for that, or somebody deleted
/// one there. A run that had one is told.
async fn forget_deleted(tx: &mut PgConnection, runtime_id: &str, phones: &[PhoneReport]) -> sqlx::Result<Vec<Lost>> {
    let there: Vec<&str> = phones.iter().filter(|phone| !phone.physical).map(|phone| phone.hardware_id.as_str()).collect();
    let gone: Vec<String> = sqlx::query_scalar("select id from attached_devices where parent_id = $1 and template is not null and state <> 'making' and hardware_id <> all($2)")
        .bind(runtime_id)
        .bind(&there)
        .fetch_all(&mut *tx)
        .await?;
    let lost = forget(tx, &gone).await?;
    Ok(lost.into_iter().map(|(workstream_id, run_id, name)| Lost { workstream_id, run_id, message: format!("{name} is gone: it was deleted on its computer") }).collect())
}

/// Forgets what was connected to a made device that is gone.
pub(crate) async fn forget_on(tx: &mut PgConnection, device_id: &str) -> sqlx::Result<()> {
    let gone: Vec<String> = sqlx::query_scalar("select id from attached_devices where parent_id = $1").bind(device_id).fetch_all(&mut *tx).await?;
    forget(tx, &gone).await.map(drop)
}

/// Forgets phones, emulators and simulators, and gives the workstream and run that still had one, with its name.
async fn forget(tx: &mut PgConnection, gone: &[String]) -> sqlx::Result<Vec<(String, String, String)>> {
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "with ended as (delete from device_holds where device_id = any($1) returning device_id, run_id, state)
         select r.workstream_id, e.run_id, d.name from ended e join attached_devices d on d.id = e.device_id join runs r on r.id = e.run_id where e.state = 'held'",
    )
    .bind(gone)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("delete from device_facts where device_id = any($1)").bind(gone).execute(&mut *tx).await?;
    sqlx::query("delete from attached_devices where id = any($1)").bind(gone).execute(&mut *tx).await?;
    crate::stream::publish_hint(tx, StreamHintKind::Runtime).await?;
    Ok(rows)
}

pub enum Reset {
    Done,
    Unknown,
    /// A real phone is never erased.
    Phone,
    InUse,
}

/// Deletes an emulator or simulator that no run has; a fresh one is made when a run needs it.
pub async fn reset(hub: &WorkerHub, id: &str) -> Result<Reset> {
    let mut tx = alone(hub.pool()).await?;
    let lost = settle(&mut tx).await?;
    let row: Option<(bool, String, Option<String>)> =
        sqlx::query_as("select d.template is not null, d.state, h.state from attached_devices d left join device_holds h on h.device_id = d.id where d.id = $1").bind(id).fetch_optional(&mut *tx).await?;
    let done = match row {
        None => Reset::Unknown,
        Some((false, ..)) => Reset::Phone,
        Some((true, state, hold)) if state == "making" || matches!(hold.as_deref(), Some("held" | "claimed")) => Reset::InUse,
        Some(_) => {
            sqlx::query("delete from device_holds where device_id = $1").bind(id).execute(&mut *tx).await?;
            sqlx::query("update attached_devices set state = 'removing', attention = null where id = $1").bind(id).execute(&mut *tx).await?;
            crate::stream::publish_hint(&mut tx, StreamHintKind::Runtime).await?;
            Reset::Done
        }
    };
    tx.commit().await?;
    tell(hub.pool(), lost).await?;
    hub.holds.wanted.notify_one();
    Ok(done)
}

/// Takes what a computer says about the phones on it, and answers with what it has to do with them.
pub async fn reported(hub: &WorkerHub, runtime_id: &str, conn: u64, phones: &[PhoneReport]) -> Result<()> {
    let db = hub.pool();
    let mut tx = alone(db).await?;
    let mut lost = settle(&mut tx).await?;
    for phone in phones {
        if let Some(access) = &phone.access {
            lost.extend(note_access(&mut tx, runtime_id, &phone.hardware_id, access).await?);
        }
    }
    lost.extend(forget_deleted(&mut tx, runtime_id, phones).await?);
    tx.commit().await?;
    tell(db, lost).await?;
    send_orders(hub, runtime_id, conn, true).await?;
    hub.holds.wanted.notify_one();
    Ok(())
}

/// Orders what the runs in line are to get, and takes a phone from a run that does not use it while another waits for it.
async fn free_idle(tx: &mut PgConnection) -> sqlx::Result<Vec<Lost>> {
    let (turns, known) = turns(&mut *tx).await?;
    let wanted: Vec<String> = turns
        .into_iter()
        .flat_map(|(_, turn)| if let Turn::Waits(there) = turn { there } else { Vec::new() })
        .map(|ix| known[ix].phone.id.clone())
        .collect();
    let rows: Vec<(String, String, String)> = sqlx::query_as(&format!(
        "update device_holds h set state = 'closing' from attached_devices d, runs r
          where d.id = h.device_id and r.id = h.run_id and h.state = 'held' and h.device_id = any($1) and h.used_at < now() - interval '{IDLE}'
         returning r.workstream_id, h.run_id, d.name"
    ))
    .bind(&wanted)
    .fetch_all(tx)
    .await?;
    let message = |name: &str| format!("Gave {name} back: this run did not use it for {IDLE} and another run waits for it");
    Ok(rows.into_iter().map(|(workstream_id, run_id, name)| Lost { workstream_id, run_id, message: message(&name) }).collect())
}

/// Ends what is over and tells the computers. True while a phone is held or waited for.
async fn advance(hub: &WorkerHub) -> Result<bool> {
    let db = hub.pool();
    let mut tx = alone(db).await?;
    let mut lost = settle(&mut tx).await?;
    lost.extend(free_idle(&mut tx).await?);
    let busy: bool = sqlx::query_scalar("select exists (select 1 from device_holds) or exists (select 1 from device_waits) or exists (select 1 from attached_devices where state in ('making', 'removing'))").fetch_one(&mut *tx).await?;
    let parents: Vec<String> = sqlx::query_scalar(
        "select d.parent_id from attached_devices d where d.state in ('making', 'removing') or exists (select 1 from device_holds h where h.device_id = d.id)
         union select l.runtime_id from device_holds h join leases l on l.id = h.lease_id where h.state = 'held'",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    tell(db, lost).await?;
    for (conn, runtime_id, ..) in hub.leasing_connections() {
        let told = hub.holds.sent.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains_key(&runtime_id);
        if told || parents.contains(&runtime_id) {
            send_orders(hub, &runtime_id, conn, false).await?;
        }
    }
    Ok(busy)
}

/// Has the holds looked after now rather than at the next tick.
pub(crate) fn look(hub: &WorkerHub) {
    hub.holds.wanted.notify_one();
}

/// Looks after the holds until the server stops.
pub async fn run(hub: Arc<WorkerHub>) {
    loop {
        let busy = advance(&hub).await.unwrap_or_else(|err| {
            eprintln!("[server] could not look after the phones runs hold; it is tried again: {err:#}");
            true
        });
        hub.holds.files.drop_old(&hub.run_context().data_dir).await;
        let _ = tokio::time::timeout(if busy { OPEN_TICK } else { IDLE_TICK }, hub.holds.wanted.notified()).await;
    }
}

fn time_limit(op: PhoneOp, seconds: i64) -> Duration {
    match op {
        PhoneOp::Install => Duration::from_secs(10 * 60),
        PhoneOp::Record => Duration::from_secs(seconds as u64 + 90),
        PhoneOp::Erase => Duration::from_secs(6 * 60),
        PhoneOp::Tap | PhoneOp::Type | PhoneOp::Ui => Duration::from_secs(3 * 60),
        PhoneOp::Launch | PhoneOp::Screenshot | PhoneOp::Logs => Duration::from_secs(90),
    }
}

/// One step on a phone the run holds. The files of a run on another computer pass through this server.
pub async fn use_device(p: &Planning<'_>, token: &str, input: &Value) -> Result<Result<Value, String>> {
    let db = p.db();
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned);
    let Some(caller) = caller(db, token).await? else { return Ok(Err(NO_LEASE.into())) };
    let Some(op) = text("op").and_then(|op| PhoneOp::from_wire(&op)) else { return Ok(Err("Say what to do with op: install, launch, tap, type, ui, screenshot, record, logs or erase.".into())) };
    let mut tx = alone(db).await?;
    let lost = settle(&mut tx).await?;
    let mine = held(&mut tx, &caller.lease_id).await?;
    let known = known(&mut tx).await?;
    tx.commit().await?;
    tell(db, lost).await?;
    let named = text("device");
    let mut fitting = mine.iter().filter_map(|held| known.iter().find(|known| known.phone.id == held.device_id).map(|known| (held, &known.phone))).filter(|(held, phone)| {
        named.as_ref().is_none_or(|name| phone.id == *name || phone.name.eq_ignore_ascii_case(name) || held.serial() == name || held.hardware_id == *name)
    });
    let (Some((held, phone)), other) = (fitting.next(), fitting.next()) else {
        return Ok(Err(match (mine.is_empty(), named) {
            (false, Some(name)) => format!("This run has no phone called {name}."),
            _ => "This run has no phone. Attach one first: autopilot device attach --needs android-device".into(),
        }));
    };
    if other.is_some() {
        let each: Vec<String> = mine.iter().filter_map(|held| known.iter().find(|known| known.phone.id == held.device_id)).map(|known| format!("{} ({})", known.phone.id, known.phone.name)).collect();
        return Ok(Err(format!("This run has more than one phone; say which with --on: {}.", listed(&each))));
    }
    if let Some(problem) = phone.problem() {
        return Ok(Err(format!("{} cannot be used now: {problem}", phone.name)));
    }
    if !held.opened {
        return Ok(Err(format!("{} is not ready yet; run autopilot device attach again to wait for it.", phone.name)));
    }
    let here = held.parent_id == caller.runtime_id;
    let app = text("app");
    if op == PhoneOp::Launch && app.is_none() {
        return Ok(Err("Say which app to launch, by its package name or bundle id.".into()));
    }
    let (x, y, typed) = (input["x"].as_i64(), input["y"].as_i64(), input["text"].as_str().filter(|text| !text.is_empty()).map(str::to_owned));
    if op == PhoneOp::Tap && (x.is_none() || y.is_none()) {
        return Ok(Err("Say where to tap with x and y, in pixels of a screenshot.".into()));
    }
    if op == PhoneOp::Type && typed.is_none() {
        return Ok(Err("Say what to type with text.".into()));
    }
    if op == PhoneOp::Erase && phone.physical {
        return Ok(Err(format!("{} is a real phone, which Autopilot never erases.", phone.name)));
    }
    let seconds = input["seconds"].as_i64().unwrap_or(10).clamp(1, MAX_RECORD_SECONDS);
    let path = text("path");
    let name = path.as_deref().and_then(|path| path.rsplit(['/', '\\']).next()).unwrap_or("app.apk").to_owned();
    let files = &p.hub.holds.files;
    let passing = |id: &str, token: String, name: String| PhoneFile { path: None, url: Some(DeviceFiles::url(id)), token: Some(token), name };
    let upload = || {
        let (id, token) = files.open();
        json!({ "status": "upload", "fileId": id, "url": DeviceFiles::url(&id), "fileToken": token })
    };
    let (mut source, mut target, mut slot) = (None, None, None);
    match op {
        PhoneOp::Install => {
            let Some(path) = path else { return Ok(Err("Name the app's file with path.".into())) };
            source = Some(match text("fileId") {
                Some(id) => match files.token(&id) {
                    Some(token) => passing(&id, token, name),
                    None => return Ok(Err("That upload is no longer there; install the app again.".into())),
                },
                None if here => PhoneFile { path: Some(path), url: None, token: None, name },
                None => return Ok(Ok(upload())),
            });
        }
        // The run fetches and writes the file itself, so a sandboxed run cannot have the worker write outside its sandbox.
        PhoneOp::Screenshot | PhoneOp::Record => {
            let (id, token) = files.open();
            target = Some(passing(&id, token.clone(), if op == PhoneOp::Record { "record.mp4" } else { "screenshot.png" }.into()));
            slot = Some((id, token));
        }
        PhoneOp::Launch | PhoneOp::Logs | PhoneOp::Tap | PhoneOp::Type | PhoneOp::Ui | PhoneOp::Erase => {}
    }
    let exec = PhoneExec { request_id: String::new(), hold_id: held.id.clone(), op, source, target, app, seconds: Some(seconds), since: text("since"), x, y, text: typed };
    let answer = p.hub.phone_exec(&held.parent_id, exec, time_limit(op, seconds)).boxed().await;
    if !answer.ok {
        if answer.exit_code == Some(json!(PHONE_FILE_MISSING)) {
            return Ok(Ok(upload()));
        }
        return Ok(Err(answer.detail));
    }
    let mut result = json!({ "status": "done", "device": phone.name, "message": answer.detail });
    if let Some(output) = answer.output {
        match op {
            PhoneOp::Logs => {
                let (since, lines) = output.split_once('\n').unwrap_or((&output, ""));
                result["since"] = json!(since);
                result["output"] = json!(lines);
            }
            _ => result["output"] = json!(output),
        }
    }
    if let Some((id, token)) = slot {
        result["url"] = json!(DeviceFiles::url(&id));
        result["fileToken"] = json!(token);
    }
    Ok(Ok(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::phones::{example_phone, PhoneState};

    fn waiter(run_id: &str, runtime_id: &str, needs: &str) -> Waiter {
        Waiter { run_id: run_id.into(), runtime_id: runtime_id.into(), needs: parse_needs([needs]).unwrap() }
    }

    fn on(parent_id: &str, platform: PhonePlatform, name: &str, free: bool) -> Known {
        Known { parent_id: parent_id.into(), phone: example_phone(platform, name, &[("os.version", "18"), ("form", "phone")]), free, used_at: 0. }
    }

    #[test]
    fn the_oldest_run_gets_all_of_its_phones_or_none_and_keeps_them_from_younger_ones() {
        let (android, ios) = (PhonePlatform::Android, PhonePlatform::Ios);
        let known = [on("mac", android, "Pixel", true), on("mac", ios, "iPhone", false)];
        let both = waiter("r1", "mac", "android-device,ios");
        assert_eq!(line(&[both, waiter("r2", "mac", "android-device")], &known, &[]), [Turn::Waits(vec![0, 1]), Turn::Waits(vec![0])]);
        let free = [on("mac", android, "Pixel", true), on("mac", ios, "iPhone", true)];
        assert_eq!(line(&[waiter("r1", "mac", "android-device,ios"), waiter("r2", "mac", "ios")], &free, &[]), [Turn::Takes(vec![0, 1]), Turn::Waits(vec![1])]);
    }

    #[test]
    fn a_run_whose_phone_is_not_there_keeps_nobody_waiting() {
        let mut known = [on("mac", PhonePlatform::Android, "Pixel", true), on("mac", PhonePlatform::Ios, "iPhone", true)];
        known[1].phone.state = PhoneState::Absent;
        let line = line(&[waiter("r1", "mac", "android-device,ios"), waiter("r2", "mac", "android-device")], &known, &[]);
        assert_eq!(line, [Turn::Away, Turn::Takes(vec![0])]);
    }

    fn template(form: &str) -> DeviceTemplate {
        let facts = [("os.version", "18"), ("form", form)].map(|(key, value)| autopilot_contracts::devices::DeviceFact { key: key.into(), value: value.into() });
        DeviceTemplate { platform: PhonePlatform::Android, name: format!("Android {form} emulator"), facts: facts.into() }
    }

    fn made(form: &str, state: PhoneState, free: bool, used_at: f64) -> Known {
        Known { parent_id: "mac".into(), phone: AttachedDeviceView { state, ..template(form).made() }, free, used_at }
    }

    fn mac() -> Vec<Maker> {
        vec![Maker { runtime_id: "mac".into(), makes: vec![template("phone"), template("tablet")], room: MAX_MADE }]
    }

    #[test]
    fn an_emulator_that_is_there_comes_before_a_new_one_and_a_new_one_before_a_real_phone() {
        let ask = |needs| [waiter("r1", "mac", needs)];
        let real = || on("mac", PhonePlatform::Android, "Pixel", true);
        assert_eq!(line(&ask("android-device"), &[real(), made("phone", PhoneState::Ready, true, 0.)], &mac()), [Turn::Takes(vec![1])]);
        assert_eq!(line(&ask("android-device"), &[real()], &mac()), [Turn::Makes { giving_way: vec![], make: vec![("mac".into(), template("phone"))] }]);
        assert_eq!(line(&ask("android-device,physical"), &[real()], &mac()), [Turn::Takes(vec![0])]);
        assert_eq!(line(&ask("android-device"), &[made("phone", PhoneState::Making, true, 0.)], &mac()), [Turn::Makes { giving_way: vec![], make: vec![] }], "one that is being made is waited for");
        let stuck = AttachedDeviceView { attention: Some("It does not start.".into()), ..template("phone").made() };
        let stuck = Known { parent_id: "mac".into(), phone: AttachedDeviceView { state: PhoneState::Attention, ..stuck }, free: true, used_at: 0. };
        assert_eq!(line(&ask("android-device,form=phone"), &[stuck], &mac()), [Turn::Away], "the same one is not made again next to it");
    }

    #[test]
    fn two_runs_that_wait_get_two_emulators_and_the_limit_counts_those_in_use() {
        let two = [waiter("r1", "mac", "android-device"), waiter("r2", "mac", "android-device")];
        let one = || Turn::Makes { giving_way: vec![], make: vec![("mac".to_owned(), template("phone"))] };
        assert_eq!(line(&two, &[made("phone", PhoneState::Ready, false, 0.)], &mac()), [one(), one()]);
        let busy = [made("phone", PhoneState::Ready, false, 0.), made("phone", PhoneState::Ready, false, 0.)];
        assert_eq!(line(&two, &busy, &mac()), [one(), Turn::Waits(vec![0, 1])]);
        let full = [made("phone", PhoneState::Ready, false, 0.), made("tablet", PhoneState::Ready, false, 0.), made("tablet", PhoneState::Ready, false, 0.)];
        assert_eq!(line(&two[..1], &full, &mac()), [Turn::Waits(vec![0, 1, 2])]);
    }

    #[test]
    fn a_run_that_waits_for_room_does_not_lose_it_to_a_younger_one() {
        let known = [made("phone", PhoneState::Ready, false, 0.), made("phone", PhoneState::Ready, false, 0.)];
        let turns = line(&[waiter("r1", "mac", "android>=14,form=tablet,android>=15,form=tablet"), waiter("r2", "mac", "android-device,form=phone")], &known, &mac());
        assert!(matches!(&turns[..], [Turn::Waits(_), Turn::Waits(_)]), "{turns:?}");
    }

    #[test]
    fn the_spare_one_unused_longest_gives_way_and_nobody_gets_it_meanwhile() {
        let phone = |free, used_at| made("phone", PhoneState::Ready, free, used_at);
        let tablet = || waiter("r1", "mac", "android-device,form=tablet");
        let makes = |giving_way| Turn::Makes { giving_way, make: vec![("mac".to_owned(), template("tablet"))] };
        assert_eq!(line(&[tablet()], &[phone(false, 1.), phone(true, 2.), phone(true, 3.)], &mac()), [makes(vec![1])]);
        assert_eq!(line(&[tablet()], &[phone(false, 1.), phone(true, 2.)], &mac()), [makes(vec![])], "there is room");
        let busy = [phone(false, 1.), phone(false, 2.), phone(true, 3.)];
        let turns = line(&[tablet(), waiter("r2", "mac", "android-device,form=phone")], &busy, &mac());
        assert!(matches!(&turns[..], [first, Turn::Waits(_)] if *first == makes(vec![2])), "{turns:?}");
        let turns = line(&[waiter("r2", "mac", "android-device,form=phone"), tablet()], &busy, &mac());
        assert!(matches!(&turns[..], [Turn::Takes(first), Turn::Waits(_)] if *first == [2]), "{turns:?}");
        let leaving = [made("phone", PhoneState::Removing, true, 1.), phone(true, 2.), phone(true, 3.)];
        assert_eq!(line(&[tablet()], &leaving, &mac()), [makes(vec![])], "one is leaving already");
    }

    #[test]
    fn an_android_phone_can_be_used_from_afar_and_an_iphone_cannot() {
        let known = [on("box", PhonePlatform::Android, "Far", true), on("mac", PhonePlatform::Android, "Near", true), on("mac", PhonePlatform::Ios, "iPhone", true)];
        assert_eq!(line(&[waiter("r1", "mac", "android-device"), waiter("r2", "mac", "android-device")], &known, &[]), [Turn::Takes(vec![1]), Turn::Takes(vec![0])]);
        assert_eq!(line(&[waiter("r1", "box", "ios")], &known, &[]), [Turn::Away]);
    }
}
