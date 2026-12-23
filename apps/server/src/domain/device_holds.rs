use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::needs::{choose_phones, listed, parse_needs, Condition};
use autopilot_contracts::phones::{AccessState, AttachedDeviceView, PhoneAccess, PhoneExec, PhoneFile, PhoneOp, PhoneOrder, PhonePlatform, PhoneReport, PhonesHolds, PHONE_FILE_MISSING};
use autopilot_contracts::stream::StreamHintKind;
use futures_util::FutureExt as _;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Postgres, Row as _, Transaction};
use tokio::sync::Notify;

use crate::db::stored_json;
use crate::domain::device_files::DeviceFiles;
use crate::domain::ids::new_id;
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

/// A known phone, the computer it is on, and whether nobody has it.
struct Known {
    parent_id: String,
    phone: AttachedDeviceView,
    free: bool,
}

#[derive(Debug, PartialEq)]
enum Turn {
    /// It can have these phones now, by position.
    Takes(Vec<usize>),
    /// Its phones are there, but one or more of these are taken.
    Waits(Vec<usize>),
    /// A phone it wants is not there, so it keeps nobody waiting.
    Away,
}

/// Apple's tools need the phone on the same computer.
fn within_reach(platform: PhonePlatform, parent_id: &str, runtime_id: &str) -> bool {
    platform == PhonePlatform::Android || parent_id == runtime_id
}

/// Who may take which phones, oldest run first. A run gets everything it wants at once or nothing, and a phone an older run
/// waits for is not given to a younger one.
fn line(waiters: &[Waiter], known: &[Known]) -> Vec<Turn> {
    let mut taken: HashSet<usize> = (0..known.len()).filter(|ix| !known[*ix].free).collect();
    let turn = |waiter: &Waiter| {
        let needs: Vec<&Condition> = waiter.needs.iter().collect();
        let usable = |ix: &usize| {
            let Known { parent_id, phone, .. } = &known[*ix];
            phone.problem().is_none() && within_reach(phone.platform, parent_id, &waiter.runtime_id)
        };
        let mut there: Vec<usize> = (0..known.len()).filter(usable).collect();
        there.sort_by_key(|ix| known[*ix].parent_id != waiter.runtime_id);
        let choose = |among: Vec<usize>| {
            let phones: Vec<&AttachedDeviceView> = among.iter().map(|ix| &known[*ix].phone).collect();
            choose_phones(&needs, &phones).map(|chosen| chosen.into_iter().map(|at| among[at]).collect::<Vec<usize>>())
        };
        if let Some(chosen) = choose(there.iter().copied().filter(|ix| !taken.contains(ix)).collect()) {
            taken.extend(&chosen);
            return Turn::Takes(chosen);
        }
        if choose(there.clone()).is_none() {
            return Turn::Away;
        }
        let wanted: Vec<usize> = there.into_iter().filter(|ix| needs.iter().any(|need| need.describes(&known[*ix].phone))).collect();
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
async fn alone(db: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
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
    let phones = by_parent(tx).await?;
    let mut known: Vec<Known> =
        phones.into_iter().flat_map(|(parent_id, phones)| phones.into_iter().map(move |phone| (parent_id.clone(), phone))).map(|(parent_id, phone)| Known { free: !taken.contains(&phone.id), parent_id, phone }).collect();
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

/// The turn of one run, with every phone as it is now.
async fn turn_of(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<(Turn, Vec<Known>)> {
    let (known, waiters) = (known(&mut *tx).await?, waiters(tx).await?);
    let turn = line(&waiters, &known).into_iter().zip(&waiters).find(|(_, waiter)| waiter.run_id == run_id).map_or(Turn::Away, |(turn, _)| turn);
    Ok((turn, known))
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

struct Caller {
    lease_id: String,
    run_id: String,
    runtime_id: String,
    needs: Value,
}

async fn caller(db: &PgPool, token: &str) -> sqlx::Result<Option<Caller>> {
    let row: Option<(String, String, String, Value)> = sqlx::query_as(
        "select l.id, l.run_id, l.runtime_id, r.needs from leases l join runs r on r.id = l.run_id
          where l.tool_token = $1 and l.status = 'active' and l.expires_at > now() and r.status in ('leased', 'running')",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(lease_id, run_id, runtime_id, needs)| Caller { lease_id, run_id, runtime_id, needs }))
}

const NO_LEASE: &str = "This run no longer holds its computer.";

struct Held {
    id: String,
    device_id: String,
    parent_id: String,
    hardware_id: String,
    opened: bool,
}

async fn held(tx: &mut PgConnection, lease_id: &str) -> sqlx::Result<Vec<Held>> {
    let rows = sqlx::query(
        "select h.id, h.device_id, d.parent_id, d.hardware_id, h.opened_at is not null as opened
           from device_holds h join attached_devices d on d.id = h.device_id where h.lease_id = $1 and h.state = 'held' order by h.created_at, h.id",
    )
    .bind(lease_id)
    .fetch_all(tx)
    .await?;
    rows.iter()
        .map(|row| Ok(Held { id: row.try_get("id")?, device_id: row.try_get("device_id")?, parent_id: row.try_get("parent_id")?, hardware_id: row.try_get("hardware_id")?, opened: row.try_get("opened")? }))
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
        let mut waiting = "The phone is being prepared.".to_owned();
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
                return attached(db, &caller, &phones).await.map(Ok);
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

async fn attached(db: &PgPool, caller: &Caller, phones: &[(&Held, &AttachedDeviceView)]) -> Result<Value> {
    let (mut devices, mut lines) = (Vec::new(), Vec::new());
    for (held, phone) in phones {
        let here = held.parent_id == caller.runtime_id;
        let computer = runtime_name(db, &held.parent_id).await?;
        devices.push(json!({ "id": phone.id, "name": phone.name, "platform": phone.platform, "serial": held.hardware_id, "computer": computer, "here": here }));
        let how = match (phone.platform, here) {
            (PhonePlatform::Android, true) => format!("`adb` in this run reaches it and no other phone (serial {}).", held.hardware_id),
            (PhonePlatform::Android, false) => format!("It is connected to {computer}, so `adb` here does not reach it; use the commands below."),
            (PhonePlatform::Ios, _) => format!("Pass its UDID to `xcrun devicectl` and `xcodebuild`: {}. Other phones on this computer are not yours to use.", held.hardware_id),
        };
        let attention = phone.attention.as_ref().map(|attention| format!(" It needs the user first: {attention}")).unwrap_or_default();
        lines.push(format!("{} is yours. {how}{attention}", phone.title()));
    }
    lines.push(
        "`autopilot device install <file>`, `launch <app>`, `screenshot`, `record --for 20s` and `logs` work on it. Give it back with `autopilot device detach` when you no longer need it; the apps this run installed are then removed."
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
async fn orders(tx: &mut PgConnection, runtime_id: &str) -> sqlx::Result<PhonesHolds> {
    let rows = sqlx::query(
        "select h.id, d.platform, d.hardware_id, h.lease_id, h.state = 'held' as open, h.installed
           from device_holds h join attached_devices d on d.id = h.device_id
          where d.parent_id = $1 and h.state <> 'claimed' order by h.id",
    )
    .bind(runtime_id)
    .fetch_all(tx)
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
    Ok(PhonesHolds { holds })
}

/// Tells a connected computer what it has to do with its phones; `again` also when it was told the same before.
async fn send_orders(hub: &WorkerHub, runtime_id: &str, conn: u64, again: bool) -> Result<()> {
    let _sending = hub.holds.sending.lock().await;
    let holds = orders(&mut *hub.pool().acquire().await?, runtime_id).await?;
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
        sqlx::query("delete from device_holds where id = $1").bind(&access.hold_id).execute(&mut *tx).await?;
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
    tx.commit().await?;
    tell(db, lost).await?;
    send_orders(hub, runtime_id, conn, true).await?;
    hub.holds.wanted.notify_one();
    Ok(())
}

/// Takes a phone from a run that does not use it while another waits for it.
async fn free_idle(tx: &mut PgConnection) -> sqlx::Result<Vec<Lost>> {
    let (known, waiters) = (known(&mut *tx).await?, waiters(&mut *tx).await?);
    let wanted: Vec<String> = line(&waiters, &known)
        .into_iter()
        .flat_map(|turn| if let Turn::Waits(there) = turn { there } else { Vec::new() })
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
    let busy: bool = sqlx::query_scalar("select exists (select 1 from device_holds) or exists (select 1 from device_waits)").fetch_one(&mut *tx).await?;
    let parents: Vec<String> = sqlx::query_scalar("select distinct d.parent_id from device_holds h join attached_devices d on d.id = h.device_id").fetch_all(&mut *tx).await?;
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
        PhoneOp::Launch | PhoneOp::Screenshot | PhoneOp::Logs => Duration::from_secs(90),
    }
}

/// One step on a phone the run holds. The files of a run on another computer pass through this server.
pub async fn use_device(p: &Planning<'_>, token: &str, input: &Value) -> Result<Result<Value, String>> {
    let db = p.db();
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned);
    let Some(caller) = caller(db, token).await? else { return Ok(Err(NO_LEASE.into())) };
    let Some(op) = text("op").and_then(|op| PhoneOp::from_wire(&op)) else { return Ok(Err("Say what to do with op: install, launch, screenshot, record or logs.".into())) };
    let mut tx = alone(db).await?;
    let lost = settle(&mut tx).await?;
    let mine = held(&mut tx, &caller.lease_id).await?;
    let known = known(&mut tx).await?;
    tx.commit().await?;
    tell(db, lost).await?;
    let named = text("device");
    let mut fitting = mine.iter().filter_map(|held| known.iter().find(|known| known.phone.id == held.device_id).map(|known| (held, &known.phone))).filter(|(held, phone)| {
        named.as_ref().is_none_or(|name| phone.id == *name || phone.name.eq_ignore_ascii_case(name) || held.hardware_id == *name)
    });
    let (Some((held, phone)), other) = (fitting.next(), fitting.next()) else {
        return Ok(Err(match (mine.is_empty(), named) {
            (false, Some(name)) => format!("This run has no phone called {name}."),
            _ => "This run has no phone. Attach one first: autopilot device attach --needs android-device".into(),
        }));
    };
    if other.is_some() {
        return Ok(Err("This run has more than one phone; say which with --on and its name.".into()));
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
        PhoneOp::Launch | PhoneOp::Logs => {}
    }
    let exec = PhoneExec { request_id: String::new(), hold_id: held.id.clone(), op, source, target, app, seconds: Some(seconds), since: text("since") };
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
        Known { parent_id: parent_id.into(), phone: example_phone(platform, name, &[("os.version", "18"), ("form", "phone")]), free }
    }

    #[test]
    fn the_oldest_run_gets_all_of_its_phones_or_none_and_keeps_them_from_younger_ones() {
        let (android, ios) = (PhonePlatform::Android, PhonePlatform::Ios);
        let known = [on("mac", android, "Pixel", true), on("mac", ios, "iPhone", false)];
        let both = waiter("r1", "mac", "android-device,ios");
        assert_eq!(line(&[both, waiter("r2", "mac", "android-device")], &known), [Turn::Waits(vec![0, 1]), Turn::Waits(vec![0])]);
        let free = [on("mac", android, "Pixel", true), on("mac", ios, "iPhone", true)];
        assert_eq!(line(&[waiter("r1", "mac", "android-device,ios"), waiter("r2", "mac", "ios")], &free), [Turn::Takes(vec![0, 1]), Turn::Waits(vec![1])]);
    }

    #[test]
    fn a_run_whose_phone_is_not_there_keeps_nobody_waiting() {
        let mut known = [on("mac", PhonePlatform::Android, "Pixel", true), on("mac", PhonePlatform::Ios, "iPhone", true)];
        known[1].phone.state = PhoneState::Absent;
        let line = line(&[waiter("r1", "mac", "android-device,ios"), waiter("r2", "mac", "android-device")], &known);
        assert_eq!(line, [Turn::Away, Turn::Takes(vec![0])]);
    }

    #[test]
    fn an_android_phone_can_be_used_from_afar_and_an_iphone_cannot() {
        let known = [on("box", PhonePlatform::Android, "Far", true), on("mac", PhonePlatform::Android, "Near", true), on("mac", PhonePlatform::Ios, "iPhone", true)];
        assert_eq!(line(&[waiter("r1", "mac", "android-device"), waiter("r2", "mac", "android-device")], &known), [Turn::Takes(vec![1]), Turn::Takes(vec![0])]);
        assert_eq!(line(&[waiter("r1", "box", "ios")], &known), [Turn::Away]);
    }
}
