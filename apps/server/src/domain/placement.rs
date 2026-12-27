use std::collections::{HashMap, HashSet};

use autopilot_contracts::devices::{DeviceFactView, DeviceView};
use autopilot_contracts::made_devices::Driver;
use autopilot_contracts::needs::{
    listed, shortfalls, Condition, ConsideredDevice, DeviceStanding, DeviceVerdict, Need, NeedOrigin, NeedStrength, Offer, PlacementView, PreferredDevice,
};
use autopilot_contracts::phones::{AttachedDeviceView, DeviceTemplate, PhonePermission, PhonePlatform, PhoneState};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};

use crate::db::{iso, stored_json};
use crate::domain::device_permission::AskFirst;
use crate::domain::ids::new_id;
use crate::domain::made_devices::Stock;
use crate::domain::model_selection::runtime_offers_model;
use crate::domain::runtime_capabilities::SCRIPTED;
use crate::domain::workstream_grant::QueuedRun;

/// A connected computer that takes leases, with the slots it has in use.
pub struct Computer {
    pub conn: u64,
    pub runtime_id: String,
    pub name: String,
    pub incarnation: Option<String>,
    pub git: bool,
    pub forge_workspace: bool,
    pub max: i64,
    pub active: i64,
    pub adapters: Vec<Value>,
    pub docker_problem: Option<String>,
    pub capabilities: Value,
    pub facts: Vec<DeviceFactView>,
    /// The phones last connected to it, usable or not.
    pub phones: Vec<AttachedDeviceView>,
    /// The emulators and simulators that can be made on it.
    pub makes: Vec<DeviceTemplate>,
    /// Null for a computer of the user's own.
    pub made: Option<MadeFor>,
    /// What it can make devices with now.
    pub drivers: Vec<Driver>,
    /// The computer a run must ask for before it works here: this one, or the host of a made device.
    pub ask_first: Option<AskFirst>,
}

/// What a made device is for. No other work runs on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MadeFor {
    pub host: String,
    pub workstreams: Vec<String>,
}

impl Computer {
    /// The computer that opens vault items for work here.
    pub fn keeper(&self) -> &str {
        self.made.as_ref().map_or(&self.runtime_id, |made| &made.host)
    }

    fn serves(&self, job: &Job) -> bool {
        self.made.as_ref().is_none_or(|made| job.run.is_some() && made.workstreams.contains(&job.chat))
    }

    pub fn offer(&self) -> Offer<'_> {
        Offer { device_id: &self.runtime_id, name: &self.name, facts: &self.facts, phones: &self.phones, makes: &self.makes }
    }

    pub fn has_room(&self) -> bool {
        self.free() > 0
    }

    pub fn free(&self) -> i64 {
        (self.max - self.active).max(0)
    }

    fn offers(&self, adapter: &str) -> bool {
        self.adapters.iter().any(|offered| offered.as_str() == Some(adapter))
    }

    pub fn can(&self, capability: &str) -> bool {
        self.capabilities.get(capability) == Some(&Value::Bool(true))
    }
}

pub struct Fleet {
    pub computers: Vec<Computer>,
    /// The user's approved computers that take no leases now.
    pub away: Vec<DeviceView>,
    pub stock: Stock,
}

/// How far a device got before something was missing; the furthest one explains the wait best.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Tied,
    Harness,
    Needs,
    Services,
    Account,
    Vault,
    Workspace,
    /// The user does not want the run there.
    Refused,
    /// The user must answer first.
    Permission,
    /// An older job gets the room first.
    Owed,
    Claim,
}

impl Stage {
    /// Whether the computer can never take the job as it is, so that a new device may be made for it.
    pub fn is_lasting(self) -> bool {
        matches!(self, Stage::Tied | Stage::Harness | Stage::Needs | Stage::Refused)
    }
}

/// Why one device does not take a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfit {
    pub stage: Stage,
    /// About the device: `it has no Xcode`.
    pub reason: String,
    /// What the job waits for when no device gets further than this one.
    pub waiting: Option<String>,
}

impl Unfit {
    pub fn new(stage: Stage, reason: impl Into<String>, waiting: Option<String>) -> Unfit {
        Unfit { stage, reason: reason.into(), waiting }
    }
}

/// The one computer a workstream can continue on.
#[derive(Clone)]
pub struct Tie {
    pub runtime_id: String,
    pub waiting: String,
    /// Not even that computer can take it yet.
    pub blocked: bool,
}

pub struct Job {
    pub kind: &'static str,
    pub id: String,
    /// The workstream or chat it belongs to.
    pub chat: String,
    pub surface: String,
    pub adapter: String,
    /// What the worker must be able to do besides running the harness.
    pub capabilities: Vec<&'static str>,
    pub needs: Vec<Need>,
    pub musts: Vec<Condition>,
    pub guesses: Vec<Condition>,
    pub tie: Option<Tie>,
    pub queued_at: f64,
    pub waiting: Option<String>,
    pub run: Option<QueuedRun>,
    /// Its workspace was not prepared yet when the pass began, so a first claim can do no more than have it prepared.
    pub unprepared: bool,
}

impl Job {
    /// Sets what the job needs: what Autopilot knows itself, then what was stated or guessed.
    pub fn require(&mut self, stated: &[Need]) {
        let harness = (self.adapter != SCRIPTED).then(|| Condition::has(format!("harness.{}", self.adapter)));
        let tied = self.tie.as_ref().map(|tie| Condition::device(&tie.runtime_id));
        self.needs = harness.iter().chain(&tied).map(|condition| Need::must(condition, NeedOrigin::Platform)).chain(stated.iter().cloned()).collect();
        for need in stated {
            let Ok(condition) = Condition::parse(&need.need) else { continue };
            match need.strength {
                NeedStrength::Must => self.musts.push(condition),
                NeedStrength::Guess => self.guesses.push(condition),
            }
        }
    }
}

/// What the user can do about the first phone among these needs that no agent can use now, given every known phone and the
/// computer it is or was connected to.
pub fn phone_wait(needs: &[Condition], known: &[(&str, &AttachedDeviceView)]) -> Option<String> {
    needs.iter().filter(|need| need.platform().is_some()).find_map(|need| {
        let fitting = || known.iter().filter(|(_, phone)| need.describes(phone));
        if fitting().any(|(_, phone)| phone.problem().is_none()) {
            return None;
        }
        let rank = |phone: &AttachedDeviceView| (phone.allowed == PhonePermission::No, phone.state == PhoneState::Absent);
        let words = need.words();
        Some(match fitting().min_by_key(|(_, phone)| rank(phone)) {
            None => format!("Waiting for {words}: none is connected to your computers. Connect one with a cable, or change what the work needs."),
            Some((on, phone)) => match (phone.allowed, phone.state) {
                (PhonePermission::No, _) => format!("Waiting for {words}: you do not let agents use {}. Allow it in Settings under Computers, or connect another.", phone.name),
                (_, PhoneState::Absent) => format!("Waiting for {words}: connect {}, last seen on {on}.", phone.name),
                (PhonePermission::Ask, _) => format!("Waiting for {words}: allow agents to use {} on {on}, in Settings under Computers.", phone.name),
                _ => format!("Waiting for {} on {on}. {}", phone.name, phone.attention.as_deref().unwrap_or("It needs you.")),
            },
        })
    })
}

impl Fleet {
    /// Why this computer cannot take the job, from what is already known about both.
    pub fn mismatch(&self, job: &Job, computer: &Computer, guesses: &[Condition]) -> Option<Unfit> {
        if !computer.serves(job) {
            return Some(Unfit::new(Stage::Tied, "it was made for other work", None));
        }
        if let Some(tie) = &job.tie {
            if tie.blocked || tie.runtime_id != computer.runtime_id {
                let reason = if tie.blocked { "the push of its commits must be retried first" } else { "the work is tied to another computer" };
                return Some(Unfit::new(Stage::Tied, reason, Some(tie.waiting.clone())));
            }
        }
        let anything = job.run.is_some() && computer.adapters.is_empty();
        if !anything && !computer.offers(&job.adapter) {
            let harness = Condition::has(format!("harness.{}", job.adapter));
            return Some(Unfit::new(Stage::Harness, format!("it does not offer {}", harness.words()), None));
        }
        if job.capabilities.iter().any(|capability| !computer.can(capability)) {
            return Some(Unfit::new(Stage::Harness, "its worker is too old for this conversation", Some("Waiting for a computer whose worker supports this conversation. Update the worker.".into())));
        }
        if let Some(model) = job.run.as_ref().and_then(|run| run.model.as_deref()) {
            let offers = |computer: &Computer| runtime_offers_model(&computer.capabilities, &job.adapter, Some(model));
            if !offers(computer) && self.computers.iter().any(offers) {
                return Some(Unfit::new(Stage::Harness, format!("it does not offer the model {model}"), None));
            }
        }
        let lacks = self.lacks(job, computer, guesses);
        (!lacks.is_empty()).then(|| Unfit::new(Stage::Needs, listed(&lacks), None))
    }

    fn lacks(&self, job: &Job, computer: &Computer, guesses: &[Condition]) -> Vec<String> {
        let needs = || job.musts.iter().chain(guesses);
        let lacks = shortfalls(needs(), computer.offer());
        if lacks.is_empty() || !self.uses_a_far_phone(job) {
            return lacks;
        }
        let others = || self.computers.iter().filter(|other| other.runtime_id != computer.runtime_id);
        let far = others().flat_map(|other| &other.phones).filter(|phone| phone.platform == PhonePlatform::Android);
        let phones: Vec<AttachedDeviceView> = computer.phones.iter().chain(far).cloned().collect();
        let far = others().flat_map(|other| &other.makes).filter(|template| template.platform == PhonePlatform::Android);
        let makes: Vec<DeviceTemplate> = computer.makes.iter().chain(far).cloned().collect();
        shortfalls(needs(), Offer { phones: &phones, makes: &makes, ..computer.offer() })
    }

    /// Whether the job must use an Android phone from another computer, because none with a fitting phone has the rest.
    fn uses_a_far_phone(&self, job: &Job) -> bool {
        let takes = |computer: &Computer| computer.offers(&job.adapter) && job.tie.as_ref().is_none_or(|tie| tie.runtime_id == computer.runtime_id);
        job.musts.iter().any(|need| need.platform() == Some(PhonePlatform::Android))
            && !self.computers.iter().any(|computer| takes(computer) && shortfalls(&job.musts, computer.offer()).is_empty())
    }

    /// What the user can do about a phone the job needs and no computer can use now.
    fn phone_wait(&self, job: &Job) -> Option<String> {
        let connected = self.computers.iter().flat_map(|computer| computer.phones.iter().map(|phone| (computer.name.as_str(), phone)));
        let away = self.away.iter().flat_map(|device| device.attached.iter().map(|phone| (device.name.as_str(), phone)));
        phone_wait(&job.musts, &connected.chain(away).collect::<Vec<_>>())
    }

    /// Splits the guesses into those a computer with a free slot that could take the job has, all at once, and those
    /// it would have to wait for. Nothing is settled while no slot is free: the job waits whatever was guessed.
    pub fn settle_guesses(&self, job: &Job, refused: impl Fn(usize) -> bool) -> (Vec<Condition>, Vec<Condition>) {
        let mut kept: Vec<Condition> = Vec::new();
        let mut dropped = Vec::new();
        let takes = |ix: usize, computer: &Computer, kept: &[Condition]| computer.has_room() && !refused(ix) && self.mismatch(job, computer, kept).is_none();
        if !self.computers.iter().enumerate().any(|(ix, computer)| takes(ix, computer, &[])) {
            return (kept, dropped);
        }
        for guess in &job.guesses {
            kept.push(guess.clone());
            let met = self.computers.iter().enumerate().any(|(ix, computer)| takes(ix, computer, &kept));
            if !met {
                dropped.extend(kept.pop());
            }
        }
        (kept, dropped)
    }

    /// What a job waits for: the text its chat shows, if any, and the reason on record.
    pub fn waits_for(&self, job: &Job, unfit: &[Option<Unfit>]) -> (Option<String>, String) {
        let tied = job.tie.as_ref().map(|tie| tie.waiting.clone());
        let free: Vec<&str> = self.computers.iter().zip(unfit).filter(|(_, unfit)| unfit.is_none()).map(|(computer, _)| computer.name.as_str()).collect();
        if !free.is_empty() {
            let reason = tied.clone().unwrap_or_else(|| format!("Waiting for a free slot on {}.", free.join(" or ")));
            return (tied, reason);
        }
        let furthest = unfit.iter().flatten().max_by_key(|unfit| unfit.stage);
        match furthest {
            Some(Unfit { waiting: Some(waiting), .. }) => (Some(waiting.clone()), waiting.clone()),
            Some(Unfit { stage: Stage::Claim, .. }) => (None, "Waiting to start: the last try did not go through, and it is tried again.".into()),
            _ if tied.is_some() && furthest.is_none() => (tied.clone(), tied.unwrap_or_default()),
            _ => {
                let waiting = self.wanted(job, furthest.is_some_and(|unfit| unfit.stage == Stage::Harness));
                (Some(waiting.clone()), waiting)
            }
        }
    }

    fn wanted(&self, job: &Job, harness_missing: bool) -> String {
        if let Some(waiting) = self.phone_wait(job).filter(|_| !harness_missing) {
            return waiting;
        }
        let harness = (job.adapter != SCRIPTED).then(|| Condition::has(format!("harness.{}", job.adapter)));
        let all: Vec<&Condition> = harness.iter().chain(&job.musts).collect();
        let shown: Vec<String> = all.iter().filter(|need| harness_missing || job.musts.contains(need)).map(|need| need.words()).collect();
        let has_all = |device: &&DeviceView| all.iter().filter(|need| need.platform().is_none()).all(|need| need.shortfall((*device).into()).is_none());
        let away: Vec<&str> = self.away.iter().filter(has_all).map(|device| device.name.as_str()).collect();
        let what = if shown.is_empty() { job.adapter.clone() } else { listed(&shown) };
        if !away.is_empty() {
            let (names, are) = (away.join(" and "), if away.len() == 1 { "has it but is" } else { "have it but are" });
            return format!("Waiting for a computer with {what}: {names} {are} offline.");
        }
        let change = if job.musts.is_empty() { "choose another harness" } else { "change what the work needs" };
        format!("Waiting for a computer with {what}: none of yours has that. Connect one that does, or {change}.")
    }

    /// Every device and what came of it, for the record.
    pub fn considered(&self, job: &Job, unfit: &[Option<Unfit>], placed: Option<(usize, &[DeviceStanding])>) -> Vec<ConsideredDevice> {
        let connected = self.computers.iter().zip(unfit).enumerate().filter(|(_, (computer, _))| computer.serves(job)).map(|(ix, (computer, unfit))| {
            let verdict = match unfit {
                _ if placed.is_some_and(|(chosen, _)| chosen == ix) => DeviceVerdict::Chosen,
                Some(_) => DeviceVerdict::Unfit,
                None if computer.has_room() => DeviceVerdict::Fits,
                None => DeviceVerdict::Busy,
            };
            ConsideredDevice {
                device_id: computer.runtime_id.clone(),
                name: computer.name.clone(),
                verdict,
                reason: unfit.as_ref().map(|unfit| unfit.reason.clone()),
                standing: placed.map(|(_, standings)| standings[ix]),
            }
        });
        let away = self.away.iter().map(|device| {
            let lacks = shortfalls(&job.musts, device.into());
            ConsideredDevice {
                device_id: device.id.clone(),
                name: device.name.clone(),
                verdict: DeviceVerdict::Offline,
                reason: (!lacks.is_empty()).then(|| listed(&lacks)),
                standing: None,
            }
        });
        connected.chain(away).collect()
    }

    /// How many abilities only this computer has among the connected ones.
    fn special(&self, computer: &Computer) -> usize {
        let others: HashSet<String> = self.computers.iter().filter(|other| other.made.is_none() && other.runtime_id != computer.runtime_id).flat_map(abilities).collect();
        abilities(computer).filter(|ability| !others.contains(ability)).count()
    }

    /// What ranking looks at on each computer. `wanted` has the slots other waiting work wants on it, for those compared.
    pub fn standings(&self, job: &Job, home: Option<&str>, wanted: &HashMap<usize, i64>) -> Vec<DeviceStanding> {
        let of = |(ix, computer): (usize, &Computer)| {
            let special = self.special(computer) as i64;
            DeviceStanding {
                in_use: computer.active,
                free: computer.free(),
                kept: wanted.get(&ix).map(|wanted| wanted + i64::from(special > 0 && computer.active > 0)),
                has_checkout: home == Some(computer.runtime_id.as_str()),
                made: computer.made.is_some(),
                guesses: job.guesses.iter().filter(|need| need.shortfall(computer.offer()).is_none()).count() as i64,
                special,
            }
        };
        self.computers.iter().enumerate().map(of).collect()
    }

    /// The best of these computers for the job, and why.
    pub fn best(&self, job: &Job, among: &[usize], standings: &[DeviceStanding], order: &[Rule]) -> (usize, String) {
        let (best, mut reason) = rank(among, standings, order);
        if self.uses_a_far_phone(job) {
            reason.push_str(" No computer with a fitting phone has the rest of what it needs, so it uses the phone from there with `ap device`.");
        }
        (best, reason)
    }

    /// The computer ranking wants, for the record, when it is not the one that gets the job.
    pub fn preferred(&self, best: usize, chosen: usize, why: &str) -> Option<PreferredDevice> {
        let computer = &self.computers[best];
        (best != chosen).then(|| PreferredDevice { device_id: computer.runtime_id.clone(), device_name: computer.name.clone(), reason: why.to_owned() })
    }
}

fn abilities(computer: &Computer) -> impl Iterator<Item = String> + '_ {
    let phones = computer.phones.iter().filter(|phone| phone.state != PhoneState::Absent).map(|phone| format!("phone.{}", phone.platform.as_str()));
    let facts = computer.facts.iter().filter(|fact| !matches!(fact.key.as_str(), "arch" | "os.version" | "os.distro")).map(|fact| if fact.key == "os" { fact.value.clone() } else { fact.key.clone() });
    facts.chain(phones)
}

/// One thing two computers are compared by.
#[derive(Clone, Copy)]
pub enum Rule {
    Checkout,
    Own,
    Guesses,
    Room,
    Load,
    Special,
    Slots,
}

/// What ranking compares, the first difference deciding.
pub const RANKING: &[Rule] = &[Rule::Checkout, Rule::Own, Rule::Guesses, Rule::Room, Rule::Load, Rule::Special, Rule::Slots];
/// How a run that moves picks its computer while ranking only records.
pub const MOVING_UNRANKED: &[Rule] = &[Rule::Checkout, Rule::Own, Rule::Guesses, Rule::Special, Rule::Load];

impl Rule {
    /// Lower is better.
    fn score(self, on: &DeviceStanding) -> i64 {
        match self {
            Rule::Checkout => -i64::from(on.has_checkout),
            Rule::Own => i64::from(on.made),
            Rule::Guesses => -on.guesses,
            Rule::Room => i64::from(on.free <= on.kept.unwrap_or(0)),
            Rule::Load => on.in_use * 1000 / (on.in_use + on.free).max(1),
            Rule::Special => on.special,
            Rule::Slots => -on.free,
        }
    }

    fn reason(self, count: usize) -> String {
        let why = match self {
            Rule::Checkout => return "It already has this work's checkout and session.".into(),
            Rule::Own => "it is a computer of yours, which comes before one that Autopilot made",
            Rule::Guesses => "it has the most of what the work probably needs",
            Rule::Room => "it has a slot to spare, and the others keep theirs for work that waits for them or that only they can do",
            Rule::Load => "it is the least busy",
            Rule::Special => "it is the least specialised, so the others stay free for work that needs them",
            Rule::Slots => "it has the most free slots",
        };
        format!("Of the {count} that fit, {why}.")
    }
}

fn rank(among: &[usize], standings: &[DeviceStanding], order: &[Rule]) -> (usize, String) {
    if let [only] = among {
        return (*only, "It is the only computer with a free slot that fits.".into());
    }
    let mut left = among.to_vec();
    for rule in order {
        let Some(best) = left.iter().map(|ix| rule.score(&standings[*ix])).min() else { break };
        left.retain(|ix| rule.score(&standings[*ix]) == best);
        if let [only] = left[..] {
            return (only, rule.reason(among.len()));
        }
    }
    (left[0], format!("The {} that fit best are equal, and it connected first.", left.len()))
}

pub struct Placed<'a> {
    pub device_id: &'a str,
    pub epoch: Option<i64>,
    pub reason: &'a str,
    pub preferred: Option<PreferredDevice>,
    pub dropped: &'a [Condition],
    pub considered: &'a [ConsideredDevice],
}

fn texts(conditions: &[Condition]) -> Value {
    json!(conditions.iter().map(Condition::to_string).collect::<Vec<_>>())
}

pub async fn record_placed(db: &PgPool, job: &Job, placed: &Placed<'_>) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("delete from placements where job_id = $1 and device_id is null").bind(&job.id).execute(&mut *tx).await?;
    sqlx::query(
        "insert into placements (id, job_kind, job_id, epoch, device_id, reason, preferred, needs, dropped, considered)
         values ($1, $2, $3, $4::bigint::integer, $5, $6, $7, $8, $9, $10)",
    )
    .bind(new_id("place"))
    .bind(job.kind)
    .bind(&job.id)
    .bind(placed.epoch)
    .bind(placed.device_id)
    .bind(placed.reason)
    .bind(placed.preferred.as_ref().map(|preferred| json!(preferred)))
    .bind(json!(job.needs))
    .bind(texts(placed.dropped))
    .bind(json!(placed.considered))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub fn waiting_row(job: &Job, reason: &str, dropped: &[Condition], considered: &[ConsideredDevice]) -> Value {
    json!({
        "id": new_id("place"), "job_kind": job.kind, "job_id": job.id, "reason": reason,
        "needs": job.needs, "dropped": texts(dropped), "considered": considered,
    })
}

/// Keeps one waiting row per job that still waits, touched only when what it says changes.
pub async fn record_waiting(db: &PgPool, rows: &[Value]) -> sqlx::Result<()> {
    sqlx::query(
        "delete from placements p where p.device_id is null
            and not exists (select 1 from runs r where r.id = p.job_id and r.status in ('queued','recovering'))
            and not exists (select 1 from chat_turns t where t.id = p.job_id and t.status = 'queued')
            and not exists (select 1 from node_turns n where n.id = p.job_id and n.status = 'queued')",
    )
    .execute(db)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "insert into placements (id, job_kind, job_id, reason, needs, dropped, considered)
         select id, job_kind, job_id, reason, needs, dropped, considered
           from jsonb_to_recordset($1) as x(id text, job_kind text, job_id text, reason text, needs jsonb, dropped jsonb, considered jsonb)
         on conflict (job_id) where device_id is null
         do update set reason = excluded.reason, needs = excluded.needs, dropped = excluded.dropped, considered = excluded.considered, created_at = now()
          where (placements.reason, placements.needs, placements.dropped, placements.considered)
                is distinct from (excluded.reason, excluded.needs, excluded.dropped, excluded.considered)",
    )
    .bind(json!(rows))
    .execute(db)
    .await?;
    Ok(())
}

fn read<T: DeserializeOwned>(row: &sqlx::postgres::PgRow, column: &str) -> sqlx::Result<Vec<T>> {
    let stored = stored_json(&row.try_get(column)?);
    Ok(stored.as_array().into_iter().flatten().filter_map(|item| serde_json::from_value(item.clone()).ok()).collect())
}

/// Why the job waits, or else why it last ran where it ran.
pub async fn latest(db: &PgPool, job_id: &str) -> sqlx::Result<Option<PlacementView>> {
    let row = sqlx::query(
        "select p.*, rt.name as device_name from placements p left join runtimes rt on rt.id = p.device_id
          where p.job_id = $1 order by (p.device_id is null) desc, p.created_at desc limit 1",
    )
    .bind(job_id)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let preferred: Option<Value> = row.try_get("preferred")?;
    Ok(Some(PlacementView {
        job_id: row.try_get("job_id")?,
        job_kind: row.try_get("job_kind")?,
        device_id: row.try_get("device_id")?,
        device_name: row.try_get("device_name")?,
        epoch: row.try_get::<Option<i32>, _>("epoch")?.map(i64::from),
        reason: row.try_get("reason")?,
        preferred: preferred.and_then(|preferred| serde_json::from_value(preferred).ok()),
        needs: read(&row, "needs")?,
        dropped: read(&row, "dropped")?,
        considered: read(&row, "considered")?,
        created_at: iso(row.try_get("created_at")?),
    }))
}

/// Names and presence of the computers that workstreams are tied to.
pub async fn names(db: &PgPool, ids: &[String]) -> sqlx::Result<HashMap<String, (String, bool)>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as("select id, name, status from runtimes where id = any($1)").bind(ids).fetch_all(db).await?;
    Ok(rows.into_iter().map(|(id, name, status)| (id.clone(), (name.filter(|name| !name.is_empty()).unwrap_or(id), status.as_deref() == Some("online")))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::devices::{DeviceKind, FactSource};
    use autopilot_contracts::phones::example_phone;
    use autopilot_contracts::runtime_identity::RuntimeApprovalState;

    fn facts(pairs: &[(&str, &str)]) -> Vec<DeviceFactView> {
        pairs.iter().map(|(key, value)| DeviceFactView { key: (*key).into(), value: (*value).into(), source: FactSource::Probed, checked_at: String::new() }).collect()
    }

    fn computer(name: &str, active: i64, pairs: &[(&str, &str)]) -> Computer {
        Computer {
            conn: 1,
            runtime_id: format!("rt_{name}"),
            name: name.into(),
            incarnation: None,
            git: true,
            forge_workspace: true,
            max: 2,
            active,
            adapters: vec![json!(SCRIPTED)],
            docker_problem: None,
            capabilities: Value::Null,
            facts: facts(pairs),
            phones: Vec::new(),
            makes: Vec::new(),
            made: None,
            drivers: Vec::new(),
            ask_first: None,
        }
    }

    fn away(name: &str, pairs: &[(&str, &str)]) -> DeviceView {
        DeviceView {
            id: format!("rt_{name}"),
            name: name.into(),
            kind: DeviceKind::Physical,
            online: false,
            last_seen: None,
            approval_state: RuntimeApprovalState::Approved,
            host: None,
            facts: facts(pairs),
            attached: Vec::new(),
            makes: Vec::new(),
            made: None,
        }
    }

    const MAC: &[(&str, &str)] = &[("os", "macos"), ("toolchain.xcode", "16.2"), ("toolchain.node", "22.1")];
    const BOX: &[(&str, &str)] = &[("os", "linux"), ("toolchain.node", "24.0")];

    fn job(musts: &[&str], guesses: &[&str]) -> Job {
        let need = |strength: NeedStrength| move |text: &&str| Need { need: (*text).into(), strength, origin: NeedOrigin::User, because: None };
        let stated: Vec<Need> = musts.iter().map(need(NeedStrength::Must)).chain(guesses.iter().map(need(NeedStrength::Guess))).collect();
        let mut job = Job {
            kind: "workstream",
            id: "run_1".into(),
            chat: "ws_1".into(),
            surface: "workstream".into(),
            adapter: SCRIPTED.into(),
            capabilities: Vec::new(),
            needs: Vec::new(),
            musts: Vec::new(),
            guesses: Vec::new(),
            tie: None,
            queued_at: 0.,
            waiting: None,
            run: None,
            unprepared: false,
        };
        job.require(&stated);
        job
    }

    fn unfit(fleet: &Fleet, job: &Job, guesses: &[Condition]) -> Vec<Option<Unfit>> {
        fleet.computers.iter().map(|computer| fleet.mismatch(job, computer, guesses)).collect()
    }

    fn best(fleet: &Fleet, job: &Job, home: Option<&str>, wanted: &[i64], order: &[Rule]) -> (String, String) {
        let among: Vec<usize> = (0..fleet.computers.len()).collect();
        let standings = fleet.standings(job, home, &wanted.iter().copied().enumerate().collect());
        let (ix, reason) = fleet.best(job, &among, &standings, order);
        (fleet.computers[ix].name.clone(), reason)
    }

    fn with_phone(computer: Computer, phone: AttachedDeviceView) -> Computer {
        Computer { phones: vec![phone], ..computer }
    }

    fn pixel() -> AttachedDeviceView {
        example_phone(PhonePlatform::Android, "Pixel 9a", &[("os.version", "17"), ("form", "phone")])
    }

    #[test]
    fn a_job_that_needs_a_phone_runs_on_the_computer_the_phone_is_connected_to() {
        let fleet = Fleet { computers: vec![computer("box", 0, BOX), with_phone(computer("mac", 1, MAC), pixel())], away: Vec::new(), stock: Stock::default() };
        let fits = |musts: &[&str]| unfit(&fleet, &job(musts, &[]), &[]).iter().map(Option::is_none).collect::<Vec<_>>();
        assert_eq!(fits(&["android>=14+physical"]), [false, true]);
        assert_eq!(fits(&["android", "node"]), [false, true]);
        assert_eq!(fits(&["android>=18"]), [false, false]);
        let idle = Fleet { computers: vec![with_phone(computer("mac", 0, MAC), pixel()), computer("box", 0, BOX)], away: Vec::new(), stock: Stock::default() };
        assert_eq!(best(&idle, &job(&[], &[]), None, &[0, 0], RANKING).0, "box", "work without a phone leaves the one with a phone free");
        let guessing = job(&[], &["android"]);
        assert_eq!(fleet.settle_guesses(&guessing, |_| false).1, [], "a guessed phone counts while its computer has room");
    }

    #[test]
    fn an_android_phone_is_used_from_afar_only_when_its_own_computer_lacks_the_rest() {
        let fleet = Fleet { computers: vec![computer("box", 0, BOX), with_phone(computer("mac", 0, MAC), pixel())], away: Vec::new(), stock: Stock::default() };
        let both = job(&["linux", "android"], &[]);
        assert_eq!(unfit(&fleet, &both, &[]).iter().map(Option::is_none).collect::<Vec<_>>(), [true, false]);
        assert!(fleet.best(&both, &[0], &fleet.standings(&both, None, &HashMap::new()), RANKING).1.contains("uses the phone from there"));
        let iphone = AttachedDeviceView { platform: PhonePlatform::Ios, ..pixel() };
        let fleet = Fleet { computers: vec![computer("box", 0, BOX), with_phone(computer("mac", 0, MAC), iphone)], away: Vec::new(), stock: Stock::default() };
        assert!(unfit(&fleet, &job(&["linux", "ios"], &[]), &[]).iter().all(Option::is_some), "an iPhone is only reached on its own Mac");
    }

    #[test]
    fn a_wait_for_a_phone_says_what_the_user_can_do() {
        let waits = |phone: Option<AttachedDeviceView>| {
            let mac = computer("mac", 0, MAC);
            let fleet = Fleet { computers: vec![match phone { Some(phone) => with_phone(mac, phone), None => mac }], away: Vec::new(), stock: Stock::default() };
            let job = job(&["android>=14"], &[]);
            fleet.waits_for(&job, &unfit(&fleet, &job, &[])).1
        };
        assert_eq!(waits(None), "Waiting for an Android device with Android 14 or later: none is connected to your computers. Connect one with a cable, or change what the work needs.");
        let asked = AttachedDeviceView { allowed: PhonePermission::Ask, ..pixel() };
        assert_eq!(waits(Some(asked)), "Waiting for an Android device with Android 14 or later: allow agents to use Pixel 9a on mac, in Settings under Computers.");
        let locked = AttachedDeviceView { state: PhoneState::Attention, attention: Some("Unlock the phone.".into()), ..pixel() };
        assert_eq!(waits(Some(locked)), "Waiting for Pixel 9a on mac. Unlock the phone.");
        let gone = AttachedDeviceView { state: PhoneState::Absent, ..pixel() };
        assert_eq!(waits(Some(gone)), "Waiting for an Android device with Android 14 or later: connect Pixel 9a, last seen on mac.");
    }

    #[test]
    fn a_job_fits_only_a_computer_that_itself_meets_its_needs() {
        let fleet = Fleet { computers: vec![computer("mac", 0, MAC), computer("box", 0, BOX)], away: Vec::new(), stock: Stock::default() };
        let fits = |musts: &[&str]| unfit(&fleet, &job(musts, &[]), &[]).iter().map(Option::is_none).collect::<Vec<_>>();
        assert_eq!(fits(&[]), [true, true]);
        assert_eq!(fits(&["macos", "xcode>=16"]), [true, false]);
        assert_eq!(fits(&["xcode", "node>=24"]), [false, false], "one computer has each, none has both");
    }

    #[test]
    fn a_guess_counts_while_a_free_computer_has_it_and_never_blocks() {
        let words = |list: &[&str]| list.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        let settled = |busy: (i64, i64), musts: &[&str], guesses: &[&str], refused: Option<usize>| {
            let fleet = Fleet { computers: vec![computer("mac", busy.0, MAC), computer("box", busy.1, BOX)], away: vec![away("rig", &[("gpu.cuda", "12.4")])], stock: Stock::default() };
            let (kept, dropped) = fleet.settle_guesses(&job(musts, guesses), |ix| refused == Some(ix));
            (kept.iter().map(Condition::words).collect::<Vec<_>>(), dropped.iter().map(Condition::words).collect::<Vec<_>>())
        };
        let xcode = words(&["Xcode"]);
        assert_eq!(settled((0, 0), &[], &["xcode"], None), (xcode.clone(), words(&[])));
        assert_eq!(settled((2, 0), &[], &["xcode"], None), (words(&[]), xcode.clone()), "it does not wait for a busy computer while another could take it");
        assert_eq!(settled((2, 2), &[], &["xcode"], None), (words(&[]), words(&[])), "with no free slot anywhere there is nothing to give up yet");
        assert_eq!(settled((0, 0), &[], &["gpu"], None), (words(&[]), words(&["CUDA GPU"])), "an offline computer does not count");
        assert_eq!(settled((0, 0), &["linux"], &["xcode"], None), (words(&[]), xcode.clone()), "nor one that lacks a must");
        assert_eq!(settled((0, 0), &[], &["xcode"], Some(0)), (words(&[]), xcode.clone()), "nor one that refused the job");
        assert_eq!(settled((0, 0), &[], &["xcode", "node>=24"], None), (xcode, words(&["Node 24 or later"])), "together they must fit one computer");
    }

    #[test]
    fn the_wait_names_what_is_missing_and_who_has_it() {
        let fleet = Fleet { computers: vec![computer("box", 0, BOX)], away: vec![away("Mac Studio", MAC)], stock: Stock::default() };
        let waits = |musts: &[&str]| {
            let job = job(musts, &[]);
            fleet.waits_for(&job, &unfit(&fleet, &job, &[]))
        };
        assert_eq!(waits(&["macos", "xcode>=16"]).0.unwrap(), "Waiting for a computer with macOS and Xcode 16 or later: Mac Studio has it but is offline.");
        assert_eq!(waits(&["gpu"]).0.unwrap(), "Waiting for a computer with CUDA GPU: none of yours has that. Connect one that does, or change what the work needs.");
        assert_eq!(waits(&["linux"]), (None, "Waiting for a free slot on box.".into()), "a full computer is no reason to change anything");
    }

    #[test]
    fn a_tied_job_waits_for_its_computer_unless_that_one_lacks_something() {
        let fleet = Fleet { computers: vec![computer("mac", 0, MAC), computer("box", 0, BOX)], away: Vec::new(), stock: Stock::default() };
        let tied = |to: &str, musts: &[&str]| {
            let mut job = job(musts, &[]);
            job.tie = Some(Tie { runtime_id: to.into(), waiting: format!("Waiting for {to}"), blocked: false });
            fleet.waits_for(&job, &unfit(&fleet, &job, &[])).0.unwrap()
        };
        assert_eq!(tied("rt_gone", &[]), "Waiting for rt_gone");
        assert_eq!(tied("rt_mac", &[]), "Waiting for rt_mac");
        assert!(tied("rt_box", &["xcode"]).contains("with Xcode"), "the box it is tied to has no Xcode");
    }

    fn slots(active: i64, max: i64, computer: Computer) -> Computer {
        Computer { active, max, ..computer }
    }

    fn pair(mac: (i64, i64), linux: (i64, i64)) -> Fleet {
        let computers = vec![slots(mac.0, mac.1, computer("mac", 0, MAC)), slots(linux.0, linux.1, computer("box", 0, BOX))];
        Fleet { computers, away: Vec::new(), stock: Stock::default() }
    }

    #[test]
    fn the_best_computer_has_the_work_then_the_guesses_then_the_least_load_then_the_least_to_lose() {
        let fleet = Fleet { computers: vec![computer("mac", 0, MAC), computer("box", 1, BOX), computer("twin", 0, BOX)], away: Vec::new(), stock: Stock::default() };
        let best = |guesses: &[&str], home: Option<&str>| best(&fleet, &job(&[], guesses), home, &[0, 0, 0], RANKING);
        let (name, reason) = best(&[], Some("rt_box"));
        assert!(name == "box" && reason.contains("checkout"), "{name}: {reason}");
        let (name, reason) = best(&["xcode"], None);
        assert!(name == "mac" && reason.contains("probably needs"), "{name}: {reason}");
        let (name, reason) = best(&[], None);
        assert!(name == "twin" && reason.contains("least specialised"), "of the two idle ones a plain job leaves the Mac alone: {name}: {reason}");
    }

    #[test]
    fn plain_work_goes_to_an_idle_mac_before_a_busy_box() {
        for (mac, linux) in [((0, 2), (1, 2)), ((0, 1), (1, 8)), ((0, 1), (1, 2)), ((0, 4), (3, 4))] {
            let (name, reason) = best(&pair(mac, linux), &job(&[], &[]), None, &[0, 0], RANKING);
            assert_eq!(name, "mac", "{mac:?} {linux:?}: {reason}");
        }
    }

    #[test]
    fn a_computer_at_work_keeps_its_last_slot_for_what_only_it_can_do_while_another_has_room() {
        let plain = |mac, linux| best(&pair(mac, linux), &job(&[], &[]), None, &[0, 0], RANKING);
        let (name, reason) = plain((1, 2), (5, 8));
        assert!(name == "box" && reason.contains("a slot to spare"), "the Mac is the less busy one, but has one slot left: {name}: {reason}");
        assert_eq!(plain((1, 2), (7, 8)).0, "mac", "the box is down to its last slot too, so load decides");
        assert_eq!(plain((1, 4), (4, 8)).0, "mac", "with more than one slot left load decides");
    }

    #[test]
    fn a_slot_that_waiting_work_wants_is_left_to_it() {
        let (name, reason) = best(&pair((0, 1), (1, 4)), &job(&[], &[]), None, &[1, 0], RANKING);
        assert!(name == "box" && reason.contains("a slot to spare"), "{name}: {reason}");
        assert_eq!(best(&pair((0, 1), (1, 4)), &job(&[], &[]), Some("rt_mac"), &[1, 0], RANKING).0, "mac", "its own checkout comes first");
        assert_eq!(best(&pair((0, 1), (1, 1)), &job(&[], &[]), None, &[1, 1], RANKING).0, "mac", "when nobody has a slot to spare load decides");
    }

    #[test]
    fn a_moving_run_picks_as_before_while_ranking_only_records() {
        let (name, reason) = best(&pair((0, 2), (1, 2)), &job(&[], &[]), None, &[0, 0], MOVING_UNRANKED);
        assert!(name == "box" && reason.contains("least specialised"), "{name}: {reason}");
    }

    #[test]
    fn a_placement_from_before_load_was_recorded_still_reads() {
        let old = json!({ "deviceId": "rt_box", "name": "box", "verdict": "fits", "reason": null });
        assert_eq!(serde_json::from_value::<ConsideredDevice>(old).unwrap().standing, None);
    }
}
